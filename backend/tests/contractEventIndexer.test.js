import { jest } from '@jest/globals';

// Mock config before importing the indexer
jest.mock('../src/config/index.js', () => ({
  __esModule: true,
  default: {
    indexer: {
      rpcUrl: 'https://soroban-testnet.stellar.org',
      contractIds: ['CABC123'],
      pollIntervalMs: 5000,
    },
  },
}));

// Mock stellar-sdk SorobanRpc
const mockGetEvents = jest.fn();
jest.mock('@stellar/stellar-sdk', () => ({
  SorobanRpc: {
    Server: jest.fn().mockImplementation(() => ({
      getEvents: mockGetEvents,
    })),
  },
  xdr: {
    ScVal: { fromXDR: jest.fn() },
  },
  scValToNative: jest.fn((v) => v),
}));

// Mock contractEventParser to control parseEvent behaviour
jest.mock('../src/services/contractEventParser.js', () => ({
  parseEvent: jest.fn(),
  dispatchEvent: jest.fn(),
  registerHandler: jest.fn(),
}));

import {
  parseEvent,
  dispatchEvent,
} from '../src/services/contractEventParser.js';

// Mock DatabaseService to use an in-memory store
const dbStore = { events: [], cursor: null };
jest.mock('../src/services/databaseService.js', () => {
  return {
    __esModule: true,
    default: jest.fn().mockImplementation(() => ({
      connect: jest.fn().mockResolvedValue(),
      close: jest.fn().mockResolvedValue(),
      run: jest.fn().mockImplementation((sql, params = []) => {
        if (sql.includes('INTO contract_events')) {
          dbStore.events.push(params);
        }
        if (sql.includes('contract_event_cursor')) {
          dbStore.cursor = params[1]; // last_ledger
        }
        if (sql.includes('INTO ledger_ingestion_gaps')) {
          dbStore.gaps = dbStore.gaps || [];
          dbStore.gaps.push(params);
        }
        if (sql.includes('UPDATE ledger_ingestion_gaps')) {
          dbStore.gapUpdates = dbStore.gapUpdates || [];
          dbStore.gapUpdates.push(params);
        }
        return Promise.resolve({ id: 1, changes: 1 });
      }),
      all: jest.fn().mockImplementation(() => Promise.resolve([])),
      get: jest.fn().mockImplementation((sql) => {
        if (sql.includes('contract_event_cursor')) {
          return Promise.resolve(
            dbStore.cursor !== null ? { last_ledger: dbStore.cursor } : null
          );
        }
        return Promise.resolve(null);
      }),
    })),
  };
});

let ContractEventIndexer;

beforeAll(async () => {
  const mod = require('../src/services/contractEventIndexer.js');
  // Access the class through the singleton's constructor
  ContractEventIndexer = mod.contractEventIndexer.constructor;
});

function makeIndexer() {
  const indexer = Object.create(ContractEventIndexer.prototype);
  indexer._rpcUrl = 'https://soroban-testnet.stellar.org';
  indexer._contractIds = ['CABC123'];
  indexer._intervalMs = 5000;
  indexer._timer = null;
  // These mirror what the real constructor sets up; makeIndexer uses
  // Object.create (bypassing the constructor) so they have to be assigned by
  // hand here, otherwise _poll()/_processEvent() throw on first use
  // regardless of what's under test (discovered while adding coverage for
  // #2348 - this harness was already missing these before that work).
  indexer._cb = {
    state: 'closed',
    failures: 0,
    lastFailureTime: 0,
    halfOpenAttempts: 0,
    failureThreshold: 5,
    resetTimeoutMs: 60_000,
    halfOpenMax: 1,
  };
  indexer._status = {
    running: false,
    lastPollAt: null,
    lastSuccessAt: null,
    lastError: null,
    eventsProcessed: 0,
    eventsFailed: 0,
    consecutiveErrors: 0,
    dlqDepth: 0,
  };
  indexer._errorListeners = [];
  indexer._dlqListeners = [];
  indexer._entryAttempts = new Map();
  indexer._pendingRetries = new Map();
  indexer._maxEntryAttempts = 3;
  indexer._dlqQueue = null; // skip the real BullMQ/Redis path in tests
  const { EventStreamBus } = require('../src/services/contractEventIndexer.js');
  indexer._streamBus = new EventStreamBus();

  const { default: MockDB } = require('../src/services/databaseService.js');
  indexer._db = new MockDB();
  return indexer;
}

beforeEach(() => {
  jest.clearAllMocks();
  dbStore.events = [];
  dbStore.cursor = null;
  dbStore.gaps = [];
  dbStore.gapUpdates = [];
});

describe('ContractEventIndexer', () => {
  it('saves cursor (last_ledger) after a successful poll batch', async () => {
    const raw = {
      contractId: 'CABC123',
      ledger: 42,
      topic: [],
      value: null,
      type: 'contract',
    };
    mockGetEvents.mockResolvedValue({ events: [raw], latestLedger: 42 });
    parseEvent.mockReturnValue({
      contractId: 'CABC123',
      ledgerSequence: 42,
      topics: [],
      value: null,
      rawXdr: null,
      eventType: 'contract',
    });

    const indexer = makeIndexer();
    await indexer._poll();

    expect(dbStore.cursor).toBe(42);
  });

  it('resumes from saved cursor on the next poll', async () => {
    dbStore.cursor = 100;
    mockGetEvents.mockResolvedValue({ events: [], latestLedger: 100 });

    const indexer = makeIndexer();
    await indexer._poll();

    expect(mockGetEvents).toHaveBeenCalledWith(
      expect.objectContaining({ startLedger: 100 })
    );
  });

  it('skips individual events that fail to parse without halting the loop', async () => {
    const raw1 = {
      contractId: 'CABC123',
      ledger: 10,
      topic: [],
      value: null,
      type: 'contract',
    };
    const raw2 = {
      contractId: 'CABC123',
      ledger: 11,
      topic: [],
      value: null,
      type: 'contract',
    };
    mockGetEvents.mockResolvedValue({ events: [raw1, raw2], latestLedger: 11 });

    parseEvent
      .mockImplementationOnce(() => {
        throw new Error('XDR parse failure');
      })
      .mockReturnValueOnce({
        contractId: 'CABC123',
        ledgerSequence: 11,
        topics: [],
        value: null,
        rawXdr: null,
        eventType: 'contract',
      });

    const indexer = makeIndexer();
    await expect(indexer._poll()).resolves.not.toThrow();

    // Second event was still processed
    expect(dbStore.events).toHaveLength(1);
  });

  it('inserts parsed events into contract_events table', async () => {
    const raw = {
      contractId: 'CABC123',
      ledger: 5,
      topic: [],
      value: null,
      type: 'contract',
    };
    mockGetEvents.mockResolvedValue({ events: [raw], latestLedger: 5 });
    parseEvent.mockReturnValue({
      contractId: 'CABC123',
      ledgerSequence: 5,
      topics: ['transfer'],
      value: { amount: 100 },
      rawXdr: 'base64xdr',
      eventType: 'contract',
    });

    const indexer = makeIndexer();
    await indexer._poll();

    expect(dbStore.events).toHaveLength(1);
    expect(dbStore.events[0][0]).toBe('CABC123');
    expect(dbStore.events[0][1]).toBe(5);
  });

  it('dispatches to registered handler for known contract type', async () => {
    const raw = {
      contractId: 'CABC123',
      ledger: 7,
      topic: [],
      value: null,
      type: 'contract',
    };
    mockGetEvents.mockResolvedValue({ events: [raw], latestLedger: 7 });
    const parsed = {
      contractId: 'CABC123',
      ledgerSequence: 7,
      topics: ['transfer'],
      value: null,
      rawXdr: null,
      eventType: 'contract',
    };
    parseEvent.mockReturnValue(parsed);

    const indexer = makeIndexer();
    await indexer._poll();

    expect(dispatchEvent).toHaveBeenCalledWith(parsed);
  });

  it('handles empty event batches without error', async () => {
    mockGetEvents.mockResolvedValue({ events: [], latestLedger: 0 });

    const indexer = makeIndexer();
    await expect(indexer._poll()).resolves.not.toThrow();
    expect(dbStore.events).toHaveLength(0);
  });
});

describe('ContractEventIndexer poison-entry dead-letter handling (#2348)', () => {
  it('does not halt the batch or block ledgers after a still-retrying poison entry', async () => {
    const poison = {
      contractId: 'CABC123',
      ledger: 20,
      topic: [],
      value: null,
      type: 'contract',
    };
    const healthy = {
      contractId: 'CABC123',
      ledger: 21,
      topic: [],
      value: null,
      type: 'contract',
    };
    mockGetEvents.mockResolvedValue({
      events: [poison, healthy],
      latestLedger: 21,
    });
    parseEvent
      .mockImplementationOnce(() => {
        throw new Error('XDR parse failure');
      })
      .mockReturnValueOnce({
        contractId: 'CABC123',
        ledgerSequence: 21,
        topics: [],
        value: null,
        rawXdr: null,
        eventType: 'contract',
      });

    const indexer = makeIndexer();
    await indexer._poll();

    // The healthy entry after the poison one was still processed...
    expect(dbStore.events).toHaveLength(1);
    // ...and the cursor still advanced past both, so the ledger after the
    // poison entry is never re-fetched from the RPC on the next poll.
    expect(dbStore.cursor).toBe(21);
    // Not yet quarantined: still inside its retry budget.
    expect(dbStore.gaps).toHaveLength(0);
    expect(indexer._pendingRetries.size).toBe(1);
  });

  it('retries a pending poison entry on the next poll independently of new events, and quarantines it once the retry budget is exhausted', async () => {
    const poison = {
      contractId: 'CABC123',
      ledger: 30,
      topic: [],
      value: null,
      type: 'contract',
    };
    const indexer = makeIndexer();
    indexer._maxEntryAttempts = 2;

    // First poll: poison entry fails once, goes into the pending-retry queue.
    mockGetEvents.mockResolvedValueOnce({ events: [poison], latestLedger: 30 });
    parseEvent.mockImplementationOnce(() => {
      throw new Error('XDR parse failure');
    });
    await indexer._poll();
    expect(indexer._pendingRetries.size).toBe(1);
    expect(dbStore.gaps).toHaveLength(0);

    // Second poll: no new events from the RPC, but the retry queue is
    // drained first and the same entry fails again, exhausting its budget.
    mockGetEvents.mockResolvedValueOnce({ events: [], latestLedger: 30 });
    parseEvent.mockImplementationOnce(() => {
      throw new Error('XDR parse failure');
    });
    await indexer._poll();

    expect(indexer._pendingRetries.size).toBe(0);
    expect(dbStore.gaps).toHaveLength(1);
    expect(dbStore.gaps[0][1]).toBe('30:CABC123'); // entry_id
    expect(dbStore.gaps[0][3]).toBe('parse'); // failure_class
    expect(indexer._status.dlqDepth).toBe(1);
  });

  it('a successful retry removes the entry from the pending queue without quarantining it', async () => {
    const poison = {
      contractId: 'CABC123',
      ledger: 40,
      topic: [],
      value: null,
      type: 'contract',
    };
    const indexer = makeIndexer();

    mockGetEvents.mockResolvedValueOnce({ events: [poison], latestLedger: 40 });
    parseEvent.mockImplementationOnce(() => {
      throw new Error('XDR parse failure');
    });
    await indexer._poll();
    expect(indexer._pendingRetries.size).toBe(1);

    // Next poll: the parser has since been fixed.
    mockGetEvents.mockResolvedValueOnce({ events: [], latestLedger: 40 });
    parseEvent.mockReturnValueOnce({
      contractId: 'CABC123',
      ledgerSequence: 40,
      topics: [],
      value: null,
      rawXdr: null,
      eventType: 'contract',
    });
    await indexer._poll();

    expect(indexer._pendingRetries.size).toBe(0);
    expect(dbStore.gaps).toHaveLength(0);
    expect(dbStore.events).toHaveLength(1);
  });

  it('does not quarantine or retry non-decode failures (e.g. database errors), matching pre-existing skip-and-log behavior', async () => {
    const raw = {
      contractId: 'CABC123',
      ledger: 50,
      topic: [],
      value: null,
      type: 'contract',
    };
    mockGetEvents.mockResolvedValue({ events: [raw], latestLedger: 50 });
    parseEvent.mockReturnValue({
      contractId: 'CABC123',
      ledgerSequence: 50,
      topics: [],
      value: null,
      rawXdr: null,
      eventType: 'contract',
    });

    const indexer = makeIndexer();
    indexer._db.run = jest.fn().mockImplementation((sql) => {
      if (sql.includes('INTO contract_events')) {
        throw new Error('database write failed');
      }
      return Promise.resolve({ id: 1, changes: 1 });
    });

    await expect(indexer._poll()).resolves.not.toThrow();
    expect(indexer._pendingRetries.size).toBe(0);
    expect(dbStore.gaps).toHaveLength(0);
  });
});

describe('replayQuarantinedLedgerEntries (#2348)', () => {
  it('replays a quarantined entry through the current parser and marks it successful', async () => {
    const { replayQuarantinedLedgerEntries } = require('../src/services/contractEventIndexer.js');
    const indexer = makeIndexer();
    const raw = {
      contractId: 'CABC123',
      ledger: 60,
      topic: [],
      value: null,
      type: 'contract',
    };
    indexer._db.all = jest.fn().mockResolvedValue([
      {
        id: 1,
        ledger_sequence: 60,
        entry_id: '60:CABC123',
        raw_payload: JSON.stringify(raw),
        failure_class: 'parse',
        failure_message: 'XDR parse failure',
        attempts: 3,
      },
    ]);
    parseEvent.mockReturnValueOnce({
      contractId: 'CABC123',
      ledgerSequence: 60,
      topics: [],
      value: null,
      rawXdr: null,
      eventType: 'contract',
    });

    const outcomes = await replayQuarantinedLedgerEntries({ indexer });

    expect(outcomes).toEqual([
      { id: 1, entryId: '60:CABC123', outcome: 'success' },
    ]);
    expect(dbStore.events).toHaveLength(1);
    expect(dbStore.gapUpdates[0]).toEqual(['success', null, 1]);
  });

  it('reports still_failing without throwing when the parser still cannot decode the entry', async () => {
    const { replayQuarantinedLedgerEntries } = require('../src/services/contractEventIndexer.js');
    const indexer = makeIndexer();
    const raw = { contractId: 'CABC123', ledger: 61 };
    indexer._db.all = jest.fn().mockResolvedValue([
      {
        id: 2,
        ledger_sequence: 61,
        entry_id: '61:CABC123',
        raw_payload: JSON.stringify(raw),
        failure_class: 'parse',
        failure_message: 'XDR parse failure',
        attempts: 3,
      },
    ]);
    parseEvent.mockImplementationOnce(() => {
      throw new Error('still cannot decode');
    });

    const outcomes = await replayQuarantinedLedgerEntries({ indexer });

    expect(outcomes).toEqual([
      {
        id: 2,
        entryId: '61:CABC123',
        outcome: 'still_failing',
        reason: 'still cannot decode',
      },
    ]);
    expect(dbStore.gapUpdates[0]).toEqual([
      'still_failing',
      'still cannot decode',
      2,
    ]);
  });

  it('skips a corrupt gap record instead of throwing', async () => {
    const { replayQuarantinedLedgerEntries } = require('../src/services/contractEventIndexer.js');
    const indexer = makeIndexer();
    indexer._db.all = jest.fn().mockResolvedValue([
      {
        id: 3,
        ledger_sequence: 62,
        entry_id: '62:CABC123',
        raw_payload: '{not valid json',
        failure_class: 'parse',
        failure_message: 'x',
        attempts: 3,
      },
    ]);

    const outcomes = await replayQuarantinedLedgerEntries({ indexer });

    expect(outcomes).toEqual([
      { id: 3, entryId: '62:CABC123', outcome: 'skip', reason: 'corrupt_gap_record' },
    ]);
  });
});
