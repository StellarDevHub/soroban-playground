import config from '../config/index.js';
import DatabaseService from './databaseService.js';
import { parseEvent, dispatchEvent } from './contractEventParser.js';

const INSERT_EVENT_SQL = `
  INSERT OR IGNORE INTO contract_events
    (contract_id, ledger_sequence, topics, value, raw_xdr, event_type, entry_id)
  VALUES (?, ?, ?, ?, ?, ?, ?)
`;

const LOAD_CURSOR_SQL =
  'SELECT last_ledger FROM contract_event_cursor WHERE id = 1';

const SAVE_CURSOR_SQL = `
  INSERT OR REPLACE INTO contract_event_cursor (id, cursor, last_ledger, updated_at)
  VALUES (1, ?, ?, CURRENT_TIMESTAMP)
`;

const INSERT_GAP_SQL = `
  INSERT INTO ledger_ingestion_gaps
    (ledger_sequence, entry_id, raw_payload, failure_class, failure_message, attempts)
  VALUES (?, ?, ?, ?, ?, ?)
`;

const SELECT_UNREPLAYED_GAPS_SQL = `
  SELECT id, ledger_sequence, entry_id, raw_payload, failure_class, failure_message, attempts
  FROM ledger_ingestion_gaps
  WHERE replay_outcome IS NULL OR replay_outcome != 'success'
  ORDER BY id ASC
  LIMIT ?
`;

const MARK_GAP_REPLAY_SQL = `
  UPDATE ledger_ingestion_gaps
  SET replayed_at = CURRENT_TIMESTAMP, replay_outcome = ?, replay_error = ?
  WHERE id = ?
`;

// Bounded retries for decode/validation ("poison") failures before an entry
// is quarantined (#2348). Retrying a deterministic XDR decode failure won't
// change its outcome within one process lifetime, but this still bounds how
// long the indexer holds the cursor back for it, in case a parser fix
// deploys mid-window; after the budget is exhausted it's quarantined instead
// of retried forever.
const MAX_ENTRY_ATTEMPTS = Number.parseInt(
  process.env.INDEXER_MAX_ENTRY_ATTEMPTS || '3',
  10
);

// Circuit breaker defaults
const CB_DEFAULTS = {
  failureThreshold: 5,
  resetTimeoutMs: 60_000,
  halfOpenMax: 1,
};

// Error categories for structured logging
export const ErrorCategory = {
  RPC_CONNECTION: 'rpc_connection',
  RPC_RESPONSE: 'rpc_response',
  PARSE: 'parse',
  DATABASE: 'database',
  HANDLER: 'handler',
  CURSOR: 'cursor',
  STREAM: 'stream',
  UNKNOWN: 'unknown',
};

function categorizeError(error) {
  const msg = (error?.message ?? '').toLowerCase();
  const code = error?.code;

  if (code === 'ECONNREFUSED' || code === 'ENOTFOUND' || code === 'ETIMEOUT') {
    return ErrorCategory.RPC_CONNECTION;
  }
  if (
    msg.includes('fetch') ||
    msg.includes('network') ||
    msg.includes('timeout')
  ) {
    return ErrorCategory.RPC_CONNECTION;
  }
  if (msg.includes('parse') || msg.includes('xdr') || msg.includes('decode')) {
    return ErrorCategory.PARSE;
  }
  if (
    msg.includes('database') ||
    msg.includes('sqlite') ||
    msg.includes('sql')
  ) {
    return ErrorCategory.DATABASE;
  }
  if (msg.includes('handler')) {
    return ErrorCategory.HANDLER;
  }
  if (msg.includes('stream') || msg.includes('subscriber')) {
    return ErrorCategory.STREAM;
  }
  return ErrorCategory.UNKNOWN;
}

// EventStreamBus: in-process pub/sub with multi-topic filtering for the
// high-throughput event streaming console. Subscribers receive parsed events
// matching their filter predicate; slow/failing subscribers are isolated.
export class EventStreamBus {
  constructor() {
    this._subscribers = new Set();
  }

  size() {
    return this._subscribers.size;
  }

  /**
   * Build a predicate that matches events whose topics include ANY of the
   * provided topic strings. Supports multi-topic filtering for the console.
   */
  static topicFilter(topics) {
    if (!Array.isArray(topics) || topics.length === 0) return null;
    const wanted = new Set(topics.map((t) => String(t)));
    return (event) => {
      const eventTopics = Array.isArray(event?.topics) ? event.topics : [];
      for (const t of eventTopics) {
        if (wanted.has(String(t))) return true;
      }
      return false;
    };
  }

  subscribe(listener, filter = null) {
    if (typeof listener !== 'function') {
      throw new TypeError('EventStreamBus.subscribe requires a function');
    }
    const entry = { listener, filter };
    this._subscribers.add(entry);
    return () => {
      this._subscribers.delete(entry);
    };
  }

  publish(event) {
    for (const entry of this._subscribers) {
      try {
        if (entry.filter && !entry.filter(event)) continue;
        entry.listener(event);
      } catch {
        // Isolate subscriber failures so one consumer cannot stall the indexer
      }
    }
  }
}

class ContractEventIndexer {
  constructor() {
    const { rpcUrl, contractIds, pollIntervalMs } = config.indexer;
    this._rpcUrl = rpcUrl;
    this._contractIds = contractIds;
    this._intervalMs = pollIntervalMs;
    this._db = new DatabaseService();
    this._timer = null;

    // Multi-topic event stream bus for downstream consumers (WS console, exports)
    this._streamBus = new EventStreamBus();

    // Circuit breaker state
    this._cb = {
      state: 'closed', // 'closed' | 'open' | 'half-open'
      failures: 0,
      lastFailureTime: 0,
      halfOpenAttempts: 0,
      ...CB_DEFAULTS,
    };

    // Health / status tracking
    this._status = {
      running: false,
      lastPollAt: null,
      lastSuccessAt: null,
      lastError: null,
      eventsProcessed: 0,
      eventsFailed: 0,
      consecutiveErrors: 0,
      dlqDepth: 0,
    };

    this._errorListeners = [];
    this._dlqListeners = [];

    // Per-entry retry budget for poison (decode/validation) failures (#2348).
    this._entryAttempts = new Map();
    this._maxEntryAttempts = MAX_ENTRY_ATTEMPTS;
    // Lazily created BullMQ DLQ queue; undefined = not yet attempted,
    // null = unavailable (e.g. Redis down), otherwise the live Queue.
    this._dlqQueue = undefined;
  }

  /**
   * Subscribe to dead-letter events (one per quarantined ledger entry), for
   * alerting on DLQ depth. Returns an unsubscribe function.
   */
  onDlqEvent(listener) {
    this._dlqListeners.push(listener);
    return () => {
      this._dlqListeners = this._dlqListeners.filter((l) => l !== listener);
    };
  }

  /**
   * Subscribe to indexer error events for monitoring / alerting.
   * Returns an unsubscribe function.
   */
  onError(listener) {
    this._errorListeners.push(listener);
    return () => {
      this._errorListeners = this._errorListeners.filter((l) => l !== listener);
    };
  }

  /**
   * Subscribe to the live event stream. Returns an unsubscribe function.
   * The optional filter is a predicate applied to parsed events.
   */
  subscribe(listener, filter = null) {
    return this._streamBus.subscribe(listener, filter);
  }

  /**
   * Subscribe with a multi-topic filter. `topics` is an array of topic
   * strings; events matching ANY topic are delivered. An optional extra
   * predicate can be composed on top of the topic match.
   */
  subscribeTopics(listener, topics, extraFilter = null) {
    const topicPredicate = EventStreamBus.topicFilter(topics);
    if (!topicPredicate) {
      return this._streamBus.subscribe(listener, extraFilter);
    }
    const combined = extraFilter
      ? (event) => topicPredicate(event) && extraFilter(event)
      : topicPredicate;
    return this._streamBus.subscribe(listener, combined);
  }

  /**
   * Returns a snapshot of the indexer's health status.
   */
  getStatus() {
    return {
      ...this._status,
      circuitBreaker: { ...this._cb },
      subscribers: this._streamBus.size(),
    };
  }

  async start() {
    await this._db.connect();
    this._status.running = true;
    const t = setInterval(
      () =>
        this._poll().catch((e) => {
          this._recordError(e, ErrorCategory.UNKNOWN);
        }),
      this._intervalMs
    );
    t.unref();
    this._timer = t;
    // Fire once immediately without awaiting so startup is non-blocking
    this._poll().catch((e) => {
      this._recordError(e, ErrorCategory.UNKNOWN);
    });
  }

  stop() {
    if (this._timer) {
      clearInterval(this._timer);
      this._timer = null;
    }
    this._status.running = false;
  }

  // ── Circuit breaker ─────────────────────────────────────────────────────────

  _isCircuitOpen() {
    if (this._cb.state === 'open') {
      const elapsed = Date.now() - this._cb.lastFailureTime;
      if (elapsed >= this._cb.resetTimeoutMs) {
        this._cb.state = 'half-open';
        this._cb.halfOpenAttempts = 0;
        return false;
      }
      return true;
    }
    return false;
  }

  _recordFailure() {
    this._cb.failures++;
    this._cb.lastFailureTime = Date.now();
    if (this._cb.failures >= this._cb.failureThreshold) {
      this._cb.state = 'open';
    }
  }

  _recordSuccess() {
    this._cb.failures = 0;
    this._cb.halfOpenAttempts = 0;
    this._cb.state = 'closed';
  }

  // ── Structured error reporting ──────────────────────────────────────────────

  _recordError(error, category = null) {
    const cat = category || categorizeError(error);
    const entry = {
      timestamp: new Date().toISOString(),
      category: cat,
      message: error?.message ?? String(error),
      code: error?.code,
    };

    this._status.lastError = entry;
    this._status.consecutiveErrors++;

    if (cat === ErrorCategory.STREAM) {
      // Stream fan-out failures are isolated and must not trip the breaker
      return;
    }

    if (
      cat === ErrorCategory.RPC_CONNECTION ||
      cat === ErrorCategory.RPC_RESPONSE
    ) {
      this._recordFailure();
    }

    for (const listener of this._errorListeners) {
      try {
        listener(entry);
      } catch {
        // Listener errors must not crash the indexer
      }
    }

    console.error(
      `[Indexer] ${cat} error (consecutive: ${this._status.consecutiveErrors}):`,
      error?.message ?? error
    );
  }

  // ── Cursor management ───────────────────────────────────────────────────────

  async _loadCursor() {
    try {
      const row = await this._db.get(LOAD_CURSOR_SQL);
      return row ? row.last_ledger : 0;
    } catch (e) {
      this._recordError(e, ErrorCategory.CURSOR);
      return 0;
    }
  }

  async _saveCursor(lastLedger) {
    try {
      await this._db.run(SAVE_CURSOR_SQL, [String(lastLedger), lastLedger]);
    } catch (e) {
      this._recordError(e, ErrorCategory.DATABASE);
    }
  }

  // ── Core poll loop ──────────────────────────────────────────────────────────

  async _poll() {
    if (!this._contractIds.length) return;
    if (this._isCircuitOpen()) return;

    this._status.lastPollAt = new Date().toISOString();

    if (!this._entryAttempts) this._entryAttempts = new Map();
    if (!this._pendingRetries) this._pendingRetries = new Map();
    if (typeof this._maxEntryAttempts !== 'number') {
      this._maxEntryAttempts = MAX_ENTRY_ATTEMPTS;
    }

    // Retry anything still inside its bounded retry budget from an earlier
    // poll first. This is tracked independently of the cursor on purpose:
    // the issue this fix addresses is exactly that one poison entry must
    // never head-of-line-block ledgers after it, so a still-failing retry
    // can never hold up new events below.
    await this._retryPending();

    // Dynamic import defers the SDK load until the first poll
    const sdk = await import('@stellar/stellar-sdk');
    const SorobanRpc = sdk.rpc || sdk.SorobanRpc;
    const rpcServer = new SorobanRpc.Server(this._rpcUrl);
    const startLedger = await this._loadCursor();

    let result;
    try {
      result = await rpcServer.getEvents({
        startLedger,
        filters: [{ type: 'contract', contractIds: this._contractIds }],
        limit: 200,
      });
    } catch (e) {
      const cat = categorizeError(e);
      this._recordError(e, cat);
      if (this._cb.state === 'half-open') {
        this._cb.halfOpenAttempts++;
        if (this._cb.halfOpenAttempts > this._cb.halfOpenMax) {
          this._cb.state = 'open';
          this._cb.lastFailureTime = Date.now();
        }
      }
      return;
    }

    const events = result.events ?? [];
    let latestLedger = startLedger;
    let processed = 0;
    let failed = 0;

    for (const raw of events) {
      const entryId = this._entryId(raw);
      try {
        await this._processEvent(raw);
        processed++;
        this._entryAttempts.delete(entryId);
      } catch (e) {
        failed++;
        const category = e._category || categorizeError(e);
        this._recordError(e, category);
        // The cursor always advances past this entry regardless of outcome
        // (preserving the pre-existing "one bad entry can't block the rest
        // of the batch" behavior); bounded retry/quarantine for decode and
        // validation failures is tracked separately via _pendingRetries.
        await this._handlePoisonCandidate(raw, e, category);
      }

      if (raw.ledger > latestLedger) latestLedger = raw.ledger;
    }

    if (latestLedger > startLedger) {
      await this._saveCursor(latestLedger);
    }

    // Success — reset circuit breaker and consecutive error count
    this._recordSuccess();
    this._status.lastSuccessAt = new Date().toISOString();
    this._status.consecutiveErrors = 0;
    this._status.eventsProcessed += processed;
    this._status.eventsFailed += failed;
  }

  async _processEvent(raw) {
    const parsed = parseEvent(raw);
    await this._db.run(INSERT_EVENT_SQL, [
      parsed.contractId,
      parsed.ledgerSequence,
      JSON.stringify(parsed.topics),
      JSON.stringify(parsed.value),
      parsed.rawXdr,
      parsed.eventType,
      this._entryId(raw),
    ]);

    try {
      this._streamBus.publish(parsed);
    } catch (e) {
      this._recordError(e, ErrorCategory.STREAM);
    }

    dispatchEvent(parsed);
  }

  // ── Dead-letter handling for poison entries (#2348) ─────────────────────────

  /**
   * Stable identity for a raw RPC event, used both as the idempotency key
   * for INSERT OR IGNORE into contract_events and as the retry-attempt
   * counter key. Prefers the RPC's own event id; falls back to a composite
   * of fields that should be stable for the same underlying event.
   */
  _entryId(raw) {
    if (raw?.id) return String(raw.id);
    const composite = [raw?.ledger, raw?.contractId, raw?.txHash, raw?.pagingToken]
      .filter((v) => v !== undefined && v !== null && v !== '')
      .join(':');
    if (composite) return composite;
    try {
      return `raw:${JSON.stringify(raw).slice(0, 128)}`;
    } catch {
      return `raw:${String(raw)}`;
    }
  }

  /**
   * Decide what to do with a raw event that just failed to process. Only
   * decode/validation ("poison") failures get retry/quarantine treatment;
   * other error categories keep the pre-existing skip-and-log behavior,
   * since e.g. a transient DB failure isn't the deterministic-failure case
   * this feature targets and retrying it here would be a bigger behavior
   * change than asked for.
   */
  async _handlePoisonCandidate(raw, error, category) {
    if (category !== ErrorCategory.PARSE) return;

    const entryId = this._entryId(raw);
    const attempts = (this._entryAttempts.get(entryId) || 0) + 1;
    this._entryAttempts.set(entryId, attempts);

    if (attempts < this._maxEntryAttempts) {
      this._pendingRetries.set(entryId, { raw, attempts });
      return;
    }

    this._pendingRetries.delete(entryId);
    await this._quarantineEntry(raw, error, category, attempts);
    this._entryAttempts.delete(entryId);
  }

  /**
   * Drains the bounded-retry queue. Runs at the start of every poll, before
   * fetching new events, so a still-failing entry gets another attempt on
   * its own schedule without ever blocking the ledgers that arrived after
   * it.
   */
  async _retryPending() {
    if (!this._pendingRetries || this._pendingRetries.size === 0) return;

    for (const [entryId, { raw }] of Array.from(this._pendingRetries)) {
      try {
        await this._processEvent(raw);
        this._pendingRetries.delete(entryId);
        this._entryAttempts.delete(entryId);
      } catch (e) {
        const category = e._category || categorizeError(e);
        this._recordError(e, category);
        await this._handlePoisonCandidate(raw, e, category);
      }
    }
  }

  async _quarantineEntry(raw, error, category, attempts) {
    const entryId = this._entryId(raw);
    let rawPayload;
    try {
      rawPayload = JSON.stringify(raw);
    } catch {
      rawPayload = String(raw);
    }

    try {
      await this._db.run(INSERT_GAP_SQL, [
        raw?.ledger ?? null,
        entryId,
        rawPayload,
        category,
        error?.message || String(error),
        attempts,
      ]);
    } catch (dbErr) {
      // The DB row is this feature's durable record of the quarantine; if it
      // fails to write we still proceed so ingestion isn't blocked, but this
      // is logged loudly since it means the gap has no audit trail at all.
      this._recordError(dbErr, ErrorCategory.DATABASE);
    }

    this._status.dlqDepth = (this._status.dlqDepth || 0) + 1;
    console.warn(
      `[Indexer] quarantined ledger entry ${entryId} (ledger=${raw?.ledger}) after ${attempts} attempt(s); dlqDepth=${this._status.dlqDepth}`
    );

    for (const listener of this._dlqListeners) {
      try {
        listener({
          entryId,
          ledgerSequence: raw?.ledger ?? null,
          failureClass: category,
          dlqDepth: this._status.dlqDepth,
        });
      } catch {
        // Listener errors must not crash the indexer
      }
    }

    try {
      const dlqQueue = await this._getDlqQueue();
      if (dlqQueue) {
        await dlqQueue.add(
          'quarantined-ledger-entry',
          {
            entryId,
            ledgerSequence: raw?.ledger ?? null,
            rawPayload,
            failureClass: category,
            failureMessage: error?.message || String(error),
            attempts,
          },
          {
            jobId: `ledger-dlq:${entryId}`,
            attempts: 1,
            removeOnComplete: false,
            removeOnFail: false,
          }
        );
      }
    } catch (dlqErr) {
      // Best-effort: BullMQ/Redis may simply be unavailable. The DB row
      // above already captured the quarantine durably.
      this._recordError(dlqErr, ErrorCategory.DATABASE);
    }
  }

  async _getDlqQueue() {
    if (this._dlqQueue !== undefined) return this._dlqQueue;
    try {
      const { createBullQueue } = await import('./bullmqDlqService.js');
      const { queue } = createBullQueue('ledger-ingestion-dlq', {
        defaultJobOptions: { removeOnComplete: false, removeOnFail: false },
      });
      this._dlqQueue = queue;
    } catch {
      this._dlqQueue = null;
    }
    return this._dlqQueue;
  }
}

/**
 * Replay tooling (#2348): reprocesses quarantined ledger entries through the
 * current parser (which may have since been fixed) and reports a per-entry
 * outcome. Reuses the indexer's own `_processEvent`, so a successful replay
 * writes through the same INSERT OR IGNORE path keyed on entry_id — if the
 * entry already made it into contract_events via the live poll loop in the
 * meantime, the replay is a safe no-op rather than a duplicate row.
 */
export async function replayQuarantinedLedgerEntries({
  indexer = contractEventIndexer,
  limit = 100,
} = {}) {
  const cappedLimit = Math.min(1000, Math.max(1, Number.parseInt(limit, 10) || 100));
  const rows = await indexer._db.all(SELECT_UNREPLAYED_GAPS_SQL, [cappedLimit]);
  const outcomes = [];

  for (const row of rows) {
    let raw;
    try {
      raw = JSON.parse(row.raw_payload);
    } catch (e) {
      outcomes.push({
        id: row.id,
        entryId: row.entry_id,
        outcome: 'skip',
        reason: 'corrupt_gap_record',
      });
      continue;
    }

    try {
      await indexer._processEvent(raw);
      await indexer._db.run(MARK_GAP_REPLAY_SQL, ['success', null, row.id]);
      outcomes.push({ id: row.id, entryId: row.entry_id, outcome: 'success' });
    } catch (e) {
      await indexer._db.run(
        MARK_GAP_REPLAY_SQL,
        ['still_failing', e?.message || String(e), row.id]
      );
      outcomes.push({
        id: row.id,
        entryId: row.entry_id,
        outcome: 'still_failing',
        reason: e?.message || String(e),
      });
    }
  }

  return outcomes;
}

export const contractEventIndexer = new ContractEventIndexer();
export default contractEventIndexer;
