import { xdr } from '@stellar/stellar-sdk';
import sorobanRpcManager from './sorobanRpcManager.js';
import redisService from './redisService.js';

// +15% safety buffer applied to resource bounds so submissions are not rejected
// for underestimating CPU / memory / storage requirements.
export const SAFETY_BUFFER = 1.15;

// Standard Stellar base inclusion fee per operation in stroops.
export const DEFAULT_BASE_FEE = 100;

// Approximate Soroban protocol fee rates used to decompose minResourceFee into
// refundable (events, return value, rent/storage) vs non-refundable (CPU & I/O)
// components when the RPC response does not return an explicit refundableFee.
const FEE_PER_10K_INSTRUCTIONS = 25;
const FEE_PER_1KB_READ = 6250;
const FEE_PER_1KB_WRITE = 11800;

export function applySafetyBuffer(value) {
  return Math.ceil(value * SAFETY_BUFFER);
}

function parseNonNegativeInt(value, fallback = 0) {
  if (value === undefined || value === null || value === '') {
    return fallback;
  }
  const parsed = Number.parseInt(String(value), 10);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : fallback;
}

function readField(obj, name) {
  if (!obj) return undefined;
  const value = obj[name];
  return typeof value === 'function' ? value.call(obj) : value;
}

function summarizeLedgerKey(ledgerKey) {
  try {
    const sw =
      typeof ledgerKey.switch === 'function'
        ? ledgerKey.switch()
        : ledgerKey.switch;
    const arm =
      typeof ledgerKey.arm === 'function' ? ledgerKey.arm() : ledgerKey.arm;
    const rawType =
      typeof sw === 'string'
        ? sw
        : sw?.name || arm || ledgerKey.type || 'unknown';
    const type = typeof rawType === 'string' ? rawType : String(rawType);
    const key =
      typeof ledgerKey.toXDR === 'function'
        ? ledgerKey.toXDR('base64')
        : String(ledgerKey);
    return { type, key };
  } catch {
    return { type: 'unknown', key: '' };
  }
}

/**
 * Parses a base64-encoded XDR SorobanTransactionData payload returned by
 * Soroban RPC's `simulateTransaction` method.
 *
 * Supports both Protocol 22 (`readBytes`) and Protocol 23 (`diskReadBytes`)
 * SorobanResources XDR layouts, as well as both property-based (SDK v17+)
 * and method-based XDR accessors.
 *
 * @param {string|null|undefined} transactionDataXdr
 * @returns {object|null}
 */
export function parseSorobanTransactionData(transactionDataXdr) {
  if (!transactionDataXdr || typeof transactionDataXdr !== 'string') {
    return null;
  }

  try {
    const txData = xdr.SorobanTransactionData.fromXDR(
      transactionDataXdr,
      'base64'
    );
    const resources = readField(txData, 'resources');
    const footprint = readField(resources, 'footprint');

    const readOnlyEntries = readField(footprint, 'readOnly') || [];
    const readWriteEntries = readField(footprint, 'readWrite') || [];

    const cpuInstructions = Number(readField(resources, 'instructions') || 0);
    const rawReadBytes =
      readField(resources, 'diskReadBytes') ??
      readField(resources, 'readBytes') ??
      0;
    const ledgerReadBytes = Number(rawReadBytes);
    const ledgerWriteBytes = Number(readField(resources, 'writeBytes') || 0);
    const rawResourceFee = readField(txData, 'resourceFee');
    const resourceFee =
      rawResourceFee !== undefined && rawResourceFee !== null
        ? rawResourceFee.toString()
        : '0';

    let archivedEntriesCount = 0;
    const ext = readField(txData, 'ext');
    const extSwitch = readField(ext, 'switch');
    if (extSwitch === 1) {
      const resourceExt = readField(ext, 'resourceExt');
      const archived = readField(resourceExt, 'archivedSorobanEntries');
      if (Array.isArray(archived)) {
        archivedEntriesCount = archived.length;
      }
    }

    return {
      cpuInstructions,
      ledgerReadBytes,
      ledgerWriteBytes,
      resourceFee,
      footprint: {
        readOnlyCount: readOnlyEntries.length,
        readWriteCount: readWriteEntries.length,
        totalEntries: readOnlyEntries.length + readWriteEntries.length,
        readOnly: readOnlyEntries.map(summarizeLedgerKey),
        readWrite: readWriteEntries.map(summarizeLedgerKey),
      },
      archivedEntriesCount,
    };
  } catch {
    return null;
  }
}

/**
 * Parses the optional `restorePreamble` returned by `simulateTransaction`
 * when archived contract state must be restored before invocation.
 *
 * @param {object|null|undefined} restorePreamble
 * @returns {object|null}
 */
export function parseRestorePreamble(restorePreamble) {
  if (!restorePreamble || typeof restorePreamble !== 'object') {
    return null;
  }

  const parsedResources = parseSorobanTransactionData(
    restorePreamble.transactionData
  );
  const minResourceFee = String(
    restorePreamble.minResourceFee || parsedResources?.resourceFee || '0'
  );

  return {
    required: true,
    minResourceFee,
    transactionData: restorePreamble.transactionData || null,
    resources: parsedResources,
  };
}

export function parseSimulationDiagnostics(rpcResult) {
  const diagnostics = [];

  if (rpcResult.error) {
    const code = rpcResult.error.code;
    if (
      code === 'ERR_UNDERSIZED_RESOURCE_FEE' ||
      (code === '-32010' && /resource/.test(rpcResult.error.message || ''))
    ) {
      diagnostics.push(
        'Transaction was rejected because the declared resource fee is too low. Increase the fee before re-submitting.'
      );
    } else if (
      /thost function|CPU|insufficient.*instruction|overflow/i.test(
        rpcResult.error.message || ''
      )
    ) {
      diagnostics.push(
        'The contract exceeded its CPU/resource budget during simulation. Reduce work per call or raise the resource bounds.'
      );
    }
  }

  const results = rpcResult.results || [];
  for (const result of results) {
    if (result.error) {
      const message = result.error.message || 'unknown error';
      if (/UnauthorizedError|Not authorized|auth/i.test(message)) {
        diagnostics.push(
          `Auth failed: the transaction requires authorization for: ${message}. Sign with the correct wallet before submitting.`
        );
      } else if (/VM|invalid|wasm|contract invoke/i.test(message)) {
        diagnostics.push(
          `Contract invocation error: ${message}. Verify the contract ID, arguments, and that the contract is deployed.`
        );
      } else {
        diagnostics.push(`Simulation error: ${message}`);
      }
    }
  }

  if (rpcResult.restorePreamble) {
    diagnostics.push(
      'Contract state includes archived ledger entries that require a RestoreFootprint transaction prior to submission.'
    );
  }

  return diagnostics;
}

// --- Fallback confidence & calibration --------------------------------
//
// This backend has no pre-existing per-operation fee-calibration mechanism
// to extend (feeEngine.js only wraps Horizon's classic-fee-stats escalation,
// unrelated to Soroban resource estimation), so this introduces a minimal
// one scoped to this file. There is also no hook anywhere in this codebase
// that records the real on-chain outcome of a submitted transaction against
// its estimate, so "per-operation-type" calibration as the issue describes
// isn't backed by any existing classification; this keeps one rolling
// calibration record per network instead and documents the simplification
// below rather than inventing an operation-type taxonomy nothing else uses.
const CALIBRATION_REDIS_PREFIX = 'sim_calibration';
const CALIBRATION_TTL_SECONDS = 60 * 60 * 24 * 7; // keep calibration for a week
export const CALIBRATION_STALE_MS = 1000 * 60 * 60 * 6; // 6 hours
const CALIBRATION_EWMA_ALPHA = 0.2;

function calibrationKey(network) {
  return `${CALIBRATION_REDIS_PREFIX}:${network}`;
}

/**
 * Records the real fee a previously-estimated (fallback) transaction
 * actually incurred, updating the rolling calibration factor and a
 * conservative error bar for that network. Callers that confirm a
 * fallback-estimated transaction on-chain should report the outcome here so
 * later fallback estimates degrade gracefully instead of silently.
 */
export async function recordFallbackOutcome(network, predictedFee, actualFee) {
  const predicted = Number(predictedFee);
  const actual = Number(actualFee);
  if (
    !Number.isFinite(predicted) ||
    predicted <= 0 ||
    !Number.isFinite(actual) ||
    actual < 0
  ) {
    return null;
  }

  const ratio = actual / predicted;
  const existing = await getFallbackCalibration(network);
  const prevFactor = existing?.factor ?? 1;
  const prevErrorBar = existing?.errorBar ?? 0;
  const factor = prevFactor + CALIBRATION_EWMA_ALPHA * (ratio - prevFactor);
  const deviation = Math.abs(ratio - factor);
  // Bias toward a conservative (p95-leaning) bound: jump immediately on a
  // larger-than-seen deviation, decay slowly on agreement, so a single good
  // run right after an incident doesn't erase the memory of how wrong the
  // estimate just was.
  const errorBar =
    deviation > prevErrorBar ? deviation : prevErrorBar * 0.9 + deviation * 0.1;

  const record = {
    factor,
    errorBar,
    samples: (existing?.samples ?? 0) + 1,
    updatedAt: Date.now(),
  };

  await redisService.set(
    calibrationKey(network),
    JSON.stringify(record),
    CALIBRATION_TTL_SECONDS
  );
  return record;
}

export async function getFallbackCalibration(network) {
  const raw = await redisService.get(calibrationKey(network));
  if (!raw) return null;
  try {
    const record = typeof raw === 'string' ? JSON.parse(raw) : raw;
    return record && typeof record.factor === 'number' ? record : null;
  } catch {
    return null;
  }
}

/**
 * Derives the confidence level, staleness, and acknowledgment requirement
 * for an estimate. Never silently presents a fallback result as if it were
 * a real simulation: a real RPC simulation is always `simulated`; a fallback
 * estimate is `calibrated-fallback` only while backing calibration data is
 * both present and fresh, and degrades to `heuristic` (with
 * `requiresAcknowledgment: true`) the moment either condition fails.
 */
export function buildConfidence({ fallback, calibration, now = Date.now() }) {
  if (!fallback) {
    return {
      level: 'simulated',
      asOf: now,
      ageMs: 0,
      stale: false,
      requiresAcknowledgment: false,
    };
  }

  if (calibration) {
    const ageMs = now - calibration.updatedAt;
    const stale = ageMs > CALIBRATION_STALE_MS;
    return {
      level: stale ? 'heuristic' : 'calibrated-fallback',
      asOf: calibration.updatedAt,
      ageMs,
      stale,
      requiresAcknowledgment: stale,
      ...(stale && {
        requiresAcknowledgmentReason:
          'Fee calibration data is older than the freshness tolerance; this fallback estimate is unverified against recent network conditions.',
      }),
      errorBar: calibration.errorBar,
      calibrationFactor: calibration.factor,
      calibrationSamples: calibration.samples,
    };
  }

  return {
    level: 'heuristic',
    asOf: now,
    ageMs: 0,
    stale: true,
    requiresAcknowledgment: true,
    requiresAcknowledgmentReason:
      'Soroban RPC simulation is unavailable and no calibration data exists for this network; this estimate is an unverified heuristic with no historical error bound.',
  };
}

export function estimateFallback(xdrString) {
  const xdrLength = xdrString.length;
  return {
    minResourceFee: String(1_000 + Math.ceil(xdrLength * 1.5)),
    cost: {
      cpuInsns: String(Math.min(10_000_000, 150_000 + xdrLength * 120)),
      memBytes: String(Math.min(5_000_000, 65_536 + xdrLength * 32)),
    },
    results: [{ auth: [], xdr: xdrString }],
    events: [],
    latestLedger: 100000,
  };
}

export async function callSimulateTransaction(xdrString) {
  return await sorobanRpcManager.executeRpcCall(
    async (rpcUrl, options = {}) => {
      const { signal, ...extraHeaders } = options;

      const payload = {
        jsonrpc: '2.0',
        id: Date.now(),
        method: 'simulateTransaction',
        params: { transaction: xdrString },
      };

      const response = await fetch(rpcUrl, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          ...extraHeaders,
        },
        body: JSON.stringify(payload),
        signal,
      });

      if (!response.ok) {
        throw new Error(`RPC server returned status ${response.status}`);
      }

      const data = await response.json();
      if (data.error) {
        throw new Error(data.error.message || 'Soroban RPC simulation error');
      }

      return data.result || {};
    }
  );
}

/**
 * Extracts normalized CPU, RAM, ledger I/O, and storage footprint metrics
 * from both parsed SorobanTransactionData XDR and RPC response fields.
 */
export function normalizeResourceUsage(rpcResult, parsedTxData = null) {
  const cost = rpcResult.cost || {};
  const txData =
    parsedTxData !== null
      ? parsedTxData
      : parseSorobanTransactionData(rpcResult.transactionData);

  const cpuInstructions =
    txData !== null
      ? txData.cpuInstructions
      : parseNonNegativeInt(cost.cpuInsns, 0);

  const memoryBytes = parseNonNegativeInt(
    cost.memBytes ?? rpcResult.memoryBytes,
    0
  );

  const ledgerReadBytes =
    txData !== null
      ? txData.ledgerReadBytes
      : parseNonNegativeInt(
          rpcResult.ledgerReadBytes ?? cost.ledgerReadBytes,
          0
        );

  const ledgerWriteBytes =
    txData !== null
      ? txData.ledgerWriteBytes
      : parseNonNegativeInt(
          rpcResult.ledgerWriteBytes ?? cost.ledgerWriteBytes,
          0
        );

  const readCount =
    txData !== null
      ? txData.footprint.readOnlyCount
      : parseNonNegativeInt(rpcResult.readCount, 0);

  const writeCount =
    txData !== null
      ? txData.footprint.readWriteCount
      : parseNonNegativeInt(rpcResult.writeCount, 0);

  const footprint = txData
    ? txData.footprint
    : {
        readOnlyCount: readCount,
        readWriteCount: writeCount,
        totalEntries: readCount + writeCount,
        readOnly: [],
        readWrite: [],
      };

  return {
    cpuInstructions,
    memoryBytes,
    ledgerReadBytes,
    ledgerWriteBytes,
    readCount,
    writeCount,
    footprint,
    archivedEntriesCount: txData ? txData.archivedEntriesCount : 0,
  };
}

/**
 * Computes structured fee breakdown including minimum required refundable fee,
 * non-refundable compute/IO fee, base inclusion fee, and optional restore fee.
 */
export function buildFeeBreakdown(
  rpcResult,
  parsedTxData,
  usage,
  restorePreamble
) {
  const minResourceFeeStr = String(
    rpcResult.minResourceFee ??
      parsedTxData?.resourceFee ??
      rpcResult.minFee ??
      '0'
  );
  const resourceFeeStr = String(parsedTxData?.resourceFee ?? minResourceFeeStr);

  const minResourceFeeBig = BigInt(parseNonNegativeInt(minResourceFeeStr, 0));
  const baseFeeBig = BigInt(
    parseNonNegativeInt(rpcResult.baseFee, DEFAULT_BASE_FEE)
  );
  const restoreFeeBig = BigInt(
    parseNonNegativeInt(restorePreamble?.minResourceFee, 0)
  );

  let refundableFeeBig;
  if (
    rpcResult.refundableFee !== undefined &&
    rpcResult.refundableFee !== null
  ) {
    refundableFeeBig = BigInt(parseNonNegativeInt(rpcResult.refundableFee, 0));
    if (refundableFeeBig > minResourceFeeBig) {
      refundableFeeBig = minResourceFeeBig;
    }
  } else {
    const estimatedComputeAndIoFee = BigInt(
      Math.ceil((usage.cpuInstructions / 10_000) * FEE_PER_10K_INSTRUCTIONS) +
        Math.ceil((usage.ledgerReadBytes / 1024) * FEE_PER_1KB_READ) +
        Math.ceil((usage.ledgerWriteBytes / 1024) * FEE_PER_1KB_WRITE)
    );
    refundableFeeBig =
      minResourceFeeBig > estimatedComputeAndIoFee
        ? minResourceFeeBig - estimatedComputeAndIoFee
        : 0n;
  }

  const nonRefundableFeeBig = minResourceFeeBig - refundableFeeBig;
  const estimatedTotalFeeBig = minResourceFeeBig + baseFeeBig + restoreFeeBig;

  return {
    baseFee: baseFeeBig.toString(),
    minResourceFee: minResourceFeeBig.toString(),
    resourceFee: resourceFeeStr,
    refundableFee: refundableFeeBig.toString(),
    nonRefundableFee: nonRefundableFeeBig.toString(),
    restoreFee: restoreFeeBig.toString(),
    estimatedTotalFee: estimatedTotalFeeBig.toString(),
  };
}

export function buildResourceProfile(usage) {
  const {
    cpuInstructions,
    memoryBytes,
    ledgerReadBytes,
    ledgerWriteBytes,
    readCount,
    writeCount,
  } = usage;

  return {
    cpuInstructions,
    memoryBytes,
    ledgerReadBytes,
    ledgerWriteBytes,
    readCount,
    writeCount,
    buffered: {
      cpuInstructions: applySafetyBuffer(cpuInstructions),
      memoryBytes: applySafetyBuffer(memoryBytes),
      ledgerReadBytes: applySafetyBuffer(ledgerReadBytes),
      ledgerWriteBytes: applySafetyBuffer(ledgerWriteBytes),
    },
  };
}

export function buildGasVisualizer(rpcResult, usage) {
  const events = Array.isArray(rpcResult.events) ? rpcResult.events : [];
  const diagnosticEvents = Array.isArray(rpcResult.diagnosticEvents)
    ? rpcResult.diagnosticEvents
    : [];

  const cpuBudget = Math.max(usage.cpuInstructions, 1);
  const memBudget = Math.max(usage.memoryBytes, 1);

  return {
    eventCount: events.length,
    diagnosticEventCount: diagnosticEvents.length,
    events: events.map((event, index) => ({
      index,
      type: event.type || 'contract',
      contractId: event.contractId || null,
      topics: Array.isArray(event.topic) ? event.topic.length : 0,
    })),
    budgets: {
      cpuInstructions: cpuBudget,
      memoryBytes: memBudget,
    },
  };
}

export function buildSimulationReport(
  rpcResult,
  { network, fallback, calibration = null }
) {
  const parsedTxData = parseSorobanTransactionData(rpcResult.transactionData);
  const restorePreamble = parseRestorePreamble(rpcResult.restorePreamble);
  const usage = normalizeResourceUsage(rpcResult, parsedTxData);
  const fees = buildFeeBreakdown(
    rpcResult,
    parsedTxData,
    usage,
    restorePreamble
  );
  const resourceProfile = buildResourceProfile(usage);
  const confidence = buildConfidence({ fallback: Boolean(fallback), calibration });

  // Bound a fallback estimate by the observed calibration error bar so a
  // known-bad heuristic doesn't understate the fee just because the math
  // happens to produce a small number: widen the estimated total fee by the
  // error bar's fraction when calibration data is actually backing it.
  let estimatedTotalFee = fees.estimatedTotalFee;
  if (fallback && calibration && confidence.level === 'calibrated-fallback') {
    const boundedBig = BigInt(
      Math.ceil(
        Number(fees.estimatedTotalFee) * (1 + calibration.errorBar)
      )
    );
    estimatedTotalFee = boundedBig.toString();
    fees.estimatedTotalFee = estimatedTotalFee;
  }

  return {
    network,
    fallback: Boolean(fallback),
    confidence,
    parsedTransactionData: parsedTxData !== null,
    minResourceFee: fees.minResourceFee,
    refundableFee: fees.refundableFee,
    estimatedTotalFee,
    cpuInstructions: usage.cpuInstructions,
    memoryBytes: usage.memoryBytes,
    ledgerReadBytes: usage.ledgerReadBytes,
    ledgerWriteBytes: usage.ledgerWriteBytes,
    readCount: usage.readCount,
    writeCount: usage.writeCount,
    resources: {
      cpuInstructions: usage.cpuInstructions,
      memoryBytes: usage.memoryBytes,
      ledgerReadBytes: usage.ledgerReadBytes,
      ledgerWriteBytes: usage.ledgerWriteBytes,
      readOnlyEntries: usage.footprint.readOnlyCount,
      readWriteEntries: usage.footprint.readWriteCount,
      totalFootprintEntries: usage.footprint.totalEntries,
      archivedEntriesCount: usage.archivedEntriesCount,
      footprint: usage.footprint,
    },
    fees,
    resourceProfile,
    resourceBounds: resourceProfile.buffered,
    gasVisualizer: buildGasVisualizer(rpcResult, usage),
    diagnostics: parseSimulationDiagnostics(rpcResult),
    restorePreamble,
    transactionData: rpcResult.transactionData || null,
    eventsCount: Array.isArray(rpcResult.events) ? rpcResult.events.length : 0,
    latestLedger: rpcResult.latestLedger || null,
  };
}

export async function runSimulation(
  xdrToSimulate,
  network,
  { simulateFn = callSimulateTransaction } = {}
) {
  let rpcResult;
  let fallback = false;
  try {
    rpcResult = await simulateFn(xdrToSimulate);
    if (
      !rpcResult ||
      rpcResult.error ||
      (!rpcResult.cost && !rpcResult.transactionData)
    ) {
      throw new Error(rpcResult?.error || 'Invalid simulation result from RPC');
    }
  } catch {
    rpcResult = estimateFallback(xdrToSimulate);
    fallback = true;
  }

  let calibration = null;
  if (fallback) {
    try {
      calibration = await getFallbackCalibration(network);
    } catch {
      // Calibration lookup is best-effort: a Redis outage degrades the
      // confidence level to plain `heuristic` rather than failing the
      // estimate request outright.
      calibration = null;
    }
  }

  return buildSimulationReport(rpcResult, { network, fallback, calibration });
}
