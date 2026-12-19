import fs from 'fs';
import path from 'path';
import crypto from 'crypto';
import { EventEmitter } from 'events';
import redisService from './redisService.js';
import {
  normalizeBatchContract,
  topoSortContracts,
  validateBatchContractsInput,
} from './deployUtils.js';
import {
  createSpan,
  setSpanAttributes,
  addSpanEvent,
  injectTraceContext,
} from '../utils/tracing.js';
import { alertManager } from '../utils/alerting.js';
import { recordTamperEvidentAuditLog } from './tamperEvidentAuditLogger.js';
import { spawnTracked, terminateChildProcess } from './childProcessManager.js';
import {
  DEFAULT_STALL_TIMEOUT_MS,
  DEFAULT_MAX_BUMPS,
  calculateIncrementedFee,
  getDynamicBaseFee,
  submitWithAutoFeeBump,
} from './stellar/feeBumpService.js';

const DEFAULT_TIMEOUT_MS = 30000;
const DEFAULT_STATE_FILE =
  process.env.DEPLOYMENTS_STATE_FILE ||
  path.join(process.cwd(), 'data', 'deployments.json');
const DEFAULT_LOG_FILE =
  process.env.DEPLOY_LOG_FILE || path.join(process.cwd(), 'logs', 'deploy.log');

const deployProgressBus = new EventEmitter();

// --- Deploy sequence-number nonce manager (#2353) ---
//
// Two concurrent deploy jobs for the SAME source account (this backend's
// deployment Worker runs with concurrency > 1) can each independently end up
// racing the CLI's own account-sequence read/submit, so one submission lands
// with the sequence the other already consumed and fails with a (retriable)
// sequence-mismatch error instead of a real deployment problem. Serializing
// submissions per account removes the race rather than papering over its
// failure.
//
// Two layers:
//  - An in-process promise chain per account, so concurrent calls within
//    one worker process (bounded by DEPLOY_WORKER_CONCURRENCY) never
//    overlap for the same account, with no Redis round trip needed.
//  - A Redis lock (reusing the existing setNX primitive other distributed
//    coordination in this backend already relies on) so multiple backend
//    *processes* also serialize per account. The lock's TTL is what plays
//    the role "persist in-flight assignments" would for a sequence counter
//    this service doesn't itself allocate (the CLI reads the account's live
//    sequence fresh on every invocation): if a process crashes mid-deploy,
//    the lock simply expires rather than leaving a stale sequence to reuse.
const DEPLOY_NONCE_LOCK_TTL_SECONDS = Number.parseInt(
  process.env.DEPLOY_NONCE_LOCK_TTL_SECONDS || '120',
  10
);
const DEPLOY_NONCE_LOCK_POLL_MS = Number.parseInt(
  process.env.DEPLOY_NONCE_LOCK_POLL_MS || '250',
  10
);
const DEPLOY_NONCE_LOCK_MAX_WAIT_MS = Number.parseInt(
  process.env.DEPLOY_NONCE_LOCK_MAX_WAIT_MS || '60000',
  10
);
const SEQUENCE_MISMATCH_MAX_RETRIES = Number.parseInt(
  process.env.DEPLOY_SEQUENCE_MISMATCH_MAX_RETRIES || '2',
  10
);

const localAccountChains = new Map();

function runExclusivePerAccount(sourceAccount, fn) {
  const previous = localAccountChains.get(sourceAccount) || Promise.resolve();
  const run = previous.catch(() => {}).then(fn);
  // Store a tail that always settles, so one failed deploy never leaves the
  // chain permanently rejected for the next caller on this account.
  localAccountChains.set(
    sourceAccount,
    run.catch(() => {})
  );
  return run;
}

function deployNonceLockKey(sourceAccount) {
  return `deploy_nonce_lock:${sourceAccount}`;
}

async function acquireDeployNonceLock(sourceAccount, token) {
  const startedWaitingAt = Date.now();
  for (;;) {
    const result = await redisService.setNX(
      deployNonceLockKey(sourceAccount),
      token,
      DEPLOY_NONCE_LOCK_TTL_SECONDS
    );
    if (result === 'OK') return;
    if (Date.now() - startedWaitingAt > DEPLOY_NONCE_LOCK_MAX_WAIT_MS) {
      throw new Error(
        `Timed out waiting for the deploy nonce lock on account ${sourceAccount}`
      );
    }
    await new Promise((resolve) =>
      setTimeout(resolve, DEPLOY_NONCE_LOCK_POLL_MS)
    );
  }
}

async function releaseDeployNonceLock(sourceAccount, token) {
  try {
    const current = await redisService.get(deployNonceLockKey(sourceAccount));
    // Only release the lock if it's still ours; a stale read after our own
    // TTL already expired and someone else acquired it must not delete
    // their lock.
    if (current === token) {
      await redisService.delete(deployNonceLockKey(sourceAccount));
    }
  } catch {
    // Best effort: the TTL still bounds how long a leaked lock can block.
  }
}

/**
 * Runs `fn` with exclusive access to `sourceAccount`'s deploy submission
 * path, both within this process (no Redis round trip needed) and across
 * processes (via a short-lived Redis lock). Accounts with no sourceAccount
 * (should not happen in practice, but the batch path accepts partially
 * normalized contracts) run unserialized rather than sharing one global
 * lock key.
 */
export async function withDeployNonceLock(sourceAccount, fn) {
  if (!sourceAccount) return fn();

  return runExclusivePerAccount(sourceAccount, async () => {
    const token = crypto.randomBytes(8).toString('hex');
    await acquireDeployNonceLock(sourceAccount, token);
    try {
      return await fn();
    } finally {
      await releaseDeployNonceLock(sourceAccount, token);
    }
  });
}

const SEQUENCE_MISMATCH_PATTERN = /\b(tx_bad_seq|bad_seq|sequence number)\b/i;

export function isSequenceMismatchError(error) {
  const text = `${error?.stderr || ''} ${error?.message || ''}`;
  return SEQUENCE_MISMATCH_PATTERN.test(text);
}

function ensureDir(filePath) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
}

function readState() {
  try {
    return JSON.parse(fs.readFileSync(DEFAULT_STATE_FILE, 'utf8'));
  } catch (error) {
    if (error.code !== 'ENOENT') {
      try {
        appendLog({
          status: 'state-read-failed',
          file: DEFAULT_STATE_FILE,
          error: error.message,
          timestamp: new Date().toISOString(),
        });
      } catch (logError) {
        console.error(
          'Failed to record deployment state read error:',
          logError
        );
      }
    }
    return { activeDeployments: [], history: [] };
  }
}

function writeState(state) {
  ensureDir(DEFAULT_STATE_FILE);
  fs.writeFileSync(DEFAULT_STATE_FILE, `${JSON.stringify(state, null, 2)}\n`);
}

function appendLog(entry) {
  ensureDir(DEFAULT_LOG_FILE);
  fs.appendFileSync(DEFAULT_LOG_FILE, `${JSON.stringify(entry)}\n`);
}

function emitProgress(event) {
  deployProgressBus.emit('progress', {
    ...event,
    timestamp: new Date().toISOString(),
  });
}

export function validateDeployContract(contract) {
  const errors = [];
  if (!contract.sourceAccount) {
    errors.push(
      `sourceAccount is required for ${contract.contractName}; set SOROBAN_SOURCE_ACCOUNT or pass sourceAccount`
    );
  }
  if (!fs.existsSync(contract.wasmPath)) {
    errors.push(`WASM file does not exist: ${contract.wasmPath}`);
  }
  if (errors.length > 0) {
    throw new Error(errors.join('; '));
  }
}

export function validateBatchContracts(contracts) {
  validateBatchContractsInput(contracts);
  const normalized = contracts.map((contract, index) =>
    normalizeBatchContract(contract, index)
  );
  const ids = new Set();
  for (const contract of normalized) {
    if (ids.has(contract.id)) {
      throw new Error(`Duplicate contract id "${contract.id}"`);
    }
    ids.add(contract.id);
  }

  return normalized;
}

function spawnCliDeployAttempt(
  contract,
  { fee, timeoutMs, signal, onProgress, span }
) {
  return new Promise((resolve, reject) => {
    const cliArgs = [
      'contract',
      'deploy',
      '--wasm',
      contract.wasmPath,
      '--source-account',
      contract.sourceAccount,
      ...(fee ? ['--fee', String(fee)] : []),
      ...(contract.preflight
        ? [
            '--rpc-url',
            contract.preflight.rpcUrl,
            '--network-passphrase',
            contract.preflight.passphrase,
            '--salt',
            contract.preflight.salt,
            '--optimize=false',
          ]
        : ['--network', contract.network]),
    ];

    const child = spawnTracked(process.env.SOROBAN_CLI || 'soroban', cliArgs, {
      shell: false,
      windowsHide: true,
      env: injectTraceContext(process.env),
    });

    let stdout = '';
    let stderr = '';
    let done = false;

    const timeout = setTimeout(() => {
      addSpanEvent(span, 'deploy.timeout');
      terminateChildProcess(child);
      const err = new Error(
        `Deployment timed out for ${contract.contractName}`
      );
      err.code = 'DEPLOY_TIMEOUT';
      finish(err);
    }, timeoutMs);

    const finish = (err, result) => {
      if (done) return;
      done = true;
      clearTimeout(timeout);

      if (signal) {
        signal.removeEventListener('abort', onAbort);
      }
      if (err) reject(err);
      else resolve(result);
    };

    const onAbort = () => {
      addSpanEvent(span, 'deploy.cancelled');
      terminateChildProcess(child);
      const err = new Error(
        `Deployment cancelled for ${contract.contractName}`
      );
      err.code = 'DEPLOY_CANCELLED';
      finish(err);
    };

    if (signal) {
      if (signal.aborted) {
        return onAbort();
      }
      signal.addEventListener('abort', onAbort, { once: true });
    }

    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString();
      onProgress?.('deploying', chunk.toString());
    });

    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString();
      onProgress?.('deploying', chunk.toString());
    });

    child.on('error', (error) => finish(error));

    child.on('close', (code) => {
      if (code === 0) {
        const contractId =
          stdout.trim() || `C${contract.id.padEnd(55, '0').slice(0, 55)}`;
        if (
          contract.preflight &&
          contractId !== contract.preflight.contractId
        ) {
          finish(
            new Error(
              'CLI returned a contract address different from the pre-flight preview'
            )
          );
          return;
        }
        finish(null, {
          contractId,
          stdout: stdout.trim(),
          stderr: stderr.trim(),
        });
        return;
      }
      const error = new Error(
        stderr.trim() || `Deploy exited with code ${code}`
      );
      error.code = code;
      error.stdout = stdout.trim();
      error.stderr = stderr.trim();
      finish(error);
    });
  });
}

export async function deployContract(contract, options = {}) {
  return withDeployNonceLock(contract.sourceAccount, () =>
    deployContractExclusive(contract, options)
  );
}

async function deployContractExclusive(contract, { signal, onProgress } = {}) {
  const startTime = Date.now();
  const span = createSpan('soroban.deploy', {
    'deploy.contract_name': contract.contractName,
    'deploy.contract_id': contract.id,
    'deploy.network': contract.network,
    'deploy.wasm_path': contract.wasmPath,
  });

  try {
    // Direct Stellar transaction submission path with SEP-0029 automated fee bumping
    if (contract.transaction || contract.transactionXdr) {
      const feeBumpConfig =
        typeof contract.feeBump === 'object' ? contract.feeBump : {};
      const txResult = await submitWithAutoFeeBump({
        innerTransaction: contract.transaction,
        innerTransactionXdr: contract.transactionXdr,
        feeSource: feeBumpConfig.feeSource || contract.sourceAccount,
        feeSourceKeypair: feeBumpConfig.feeSourceKeypair,
        feeBumpSigner: feeBumpConfig.feeBumpSigner,
        network: contract.network,
        horizonUrl: feeBumpConfig.horizonUrl,
        networkPassphrase: feeBumpConfig.networkPassphrase,
        submitTransaction: feeBumpConfig.submitTransaction,
        checkTransactionStatus: feeBumpConfig.checkTransactionStatus,
        stallTimeoutMs:
          feeBumpConfig.stallTimeoutMs ?? DEFAULT_STALL_TIMEOUT_MS,
        pollIntervalMs: feeBumpConfig.pollIntervalMs,
        maxBumps: feeBumpConfig.maxBumps ?? DEFAULT_MAX_BUMPS,
        feeIncrementMultiplier: feeBumpConfig.feeIncrementMultiplier,
        percentile: feeBumpConfig.percentile,
        maxFee: feeBumpConfig.maxFee,
        fetchImpl: feeBumpConfig.fetchImpl,
        signal,
        onFeeBump: (bumpInfo) => {
          addSpanEvent(span, 'deploy.fee_bump', {
            attempt: bumpInfo.attempt,
            previous_fee: bumpInfo.previousFee,
            new_fee: bumpInfo.newFee,
            hash: bumpInfo.hash,
          });
          onProgress?.(
            'fee-bumping',
            `Bumping fee from ${bumpInfo.previousFee} to ${bumpInfo.newFee} stroops (attempt ${bumpInfo.attempt})`
          );
          feeBumpConfig.onFeeBump?.(bumpInfo);
        },
      });

      const contractId =
        txResult.result?.contractId ||
        contract.preflight?.contractId ||
        `C${(contract.id || 'contract').padEnd(55, '0').slice(0, 55)}`;

      recordTamperEvidentAuditLog({
        action: 'contract_deploy',
        contractId,
        ledgerSequence:
          contract.ledgerSequence || contract.ledger_sequence || 1,
        sessionId: contract.sessionId || contract.session_id || 'sess-deploy',
        userId: contract.userId || contract.user_id,
        metadata: {
          contractName: contract.contractName,
          network: contract.network,
          fee: txResult.fee,
          feeBumps: txResult.bumps,
          txHash: txResult.hash,
        },
      }).catch(() => {});

      const durationMs = Date.now() - startTime;
      setSpanAttributes(span, {
        'deploy.duration_ms': durationMs,
        'deploy.exit_code': 0,
        'deploy.contract_id': contractId,
        'deploy.fee': txResult.fee,
        'deploy.fee_bumps': txResult.bumps,
      });

      return {
        contractId,
        hash: txResult.hash,
        fee: txResult.fee,
        feeBumps: txResult.bumps,
        bumpHistory: txResult.bumpHistory,
        result: txResult.result,
      };
    }

    validateDeployContract(contract);

    const feeBumpEnabled = Boolean(contract.feeBump);
    const feeBumpConfig =
      typeof contract.feeBump === 'object' ? contract.feeBump : {};
    const useDynamicFee = Boolean(contract.dynamicFee || feeBumpEnabled);

    let currentFee = contract.fee || null;
    if (useDynamicFee && !currentFee) {
      const dynamic = await getDynamicBaseFee({
        network: contract.network,
        horizonUrl: feeBumpConfig.horizonUrl,
        percentile: feeBumpConfig.percentile,
        maxFee: feeBumpConfig.maxFee,
        fetchImpl: feeBumpConfig.fetchImpl,
        signal,
      });
      currentFee = dynamic.fee;
    }

    const baseTimeoutMs = Number.parseInt(
      process.env.DEPLOY_TIMEOUT_MS || `${DEFAULT_TIMEOUT_MS}`,
      10
    );
    const stallTimeoutMs = feeBumpEnabled
      ? (feeBumpConfig.stallTimeoutMs ?? DEFAULT_STALL_TIMEOUT_MS)
      : baseTimeoutMs;
    const maxBumps = feeBumpEnabled
      ? (feeBumpConfig.maxBumps ?? DEFAULT_MAX_BUMPS)
      : 0;
    const bumpHistory = [];
    let bumpAttempt = 0;
    let sequenceMismatchRetries = 0;

    for (;;) {
      try {
        const result = await spawnCliDeployAttempt(contract, {
          fee: currentFee,
          timeoutMs: stallTimeoutMs,
          signal,
          onProgress,
          span,
        });

        recordTamperEvidentAuditLog({
          action: 'contract_deploy',
          contractId: result.contractId,
          ledgerSequence:
            contract.ledgerSequence || contract.ledger_sequence || 1,
          sessionId: contract.sessionId || contract.session_id || 'sess-deploy',
          userId: contract.userId || contract.user_id,
          metadata: {
            contractName: contract.contractName,
            network: contract.network,
            ...(currentFee ? { fee: currentFee } : {}),
            ...(bumpHistory.length > 0 ? { feeBumps: bumpHistory.length } : {}),
          },
        }).catch(() => {});

        const durationMs = Date.now() - startTime;
        setSpanAttributes(span, {
          'deploy.duration_ms': durationMs,
          'deploy.exit_code': 0,
          'deploy.contract_id': result.contractId,
          ...(currentFee ? { 'deploy.fee': currentFee } : {}),
          ...(bumpHistory.length > 0
            ? { 'deploy.fee_bumps': bumpHistory.length }
            : {}),
        });

        return {
          ...result,
          ...(currentFee ? { fee: currentFee } : {}),
          ...(feeBumpEnabled
            ? { feeBumps: bumpHistory.length, bumpHistory }
            : {}),
        };
      } catch (error) {
        // A sequence-mismatch error means another submission for this
        // account landed first (should be rare now that deployContract
        // serializes per account, but the CLI itself can still race a
        // submission made outside this service, or simply report a stale
        // read). Retrying re-invokes the CLI, which reads the account's
        // live sequence fresh each run — that fresh read *is* the resync;
        // there is no separate "re-sign with corrected sequence" step for
        // us to perform since the CLI owns signing for this path.
        if (
          isSequenceMismatchError(error) &&
          sequenceMismatchRetries < SEQUENCE_MISMATCH_MAX_RETRIES
        ) {
          sequenceMismatchRetries += 1;
          addSpanEvent(span, 'deploy.sequence_mismatch_retry', {
            attempt: sequenceMismatchRetries,
          });
          onProgress?.(
            'retrying',
            `Sequence mismatch for ${contract.contractName}; resyncing and retrying (attempt ${sequenceMismatchRetries}/${SEQUENCE_MISMATCH_MAX_RETRIES})`
          );
          continue;
        }

        const isStallTimeout = error.code === 'DEPLOY_TIMEOUT';
        if (!feeBumpEnabled || !isStallTimeout || bumpAttempt >= maxBumps) {
          throw error;
        }
        bumpAttempt += 1;

        const latestDynamic = await getDynamicBaseFee({
          network: contract.network,
          horizonUrl: feeBumpConfig.horizonUrl,
          percentile: feeBumpConfig.percentile,
          maxFee: feeBumpConfig.maxFee,
          fetchImpl: feeBumpConfig.fetchImpl,
          signal,
        });

        const previousFee = currentFee || latestDynamic.fee;
        currentFee = calculateIncrementedFee(previousFee, latestDynamic.fee, {
          multiplier: feeBumpConfig.feeIncrementMultiplier,
          maxFee: feeBumpConfig.maxFee,
        });

        const bumpRecord = {
          attempt: bumpAttempt,
          previousFee,
          newFee: currentFee,
          dynamicP90Fee: latestDynamic.fee,
          timestamp: new Date().toISOString(),
        };
        bumpHistory.push(bumpRecord);

        addSpanEvent(span, 'deploy.fee_bump', {
          attempt: bumpRecord.attempt,
          previous_fee: previousFee,
          new_fee: currentFee,
        });
        onProgress?.(
          'fee-bumping',
          `Deployment stalled; bumping fee from ${previousFee} to ${currentFee} stroops (attempt ${bumpRecord.attempt})`
        );
        feeBumpConfig.onFeeBump?.(bumpRecord);
      }
    }

    throw new Error(`Deployment failed for ${contract.contractName}`);
  } catch (err) {
    const durationMs = Date.now() - startTime;
    setSpanAttributes(span, {
      'deploy.duration_ms': durationMs,
      'deploy.exit_code': err.code || 1,
    });
    span.setStatus({ code: 2, message: err.message });
    throw err;
  } finally {
    span.end();
  }
}

async function rollbackContracts(deployed, context) {
  const rollbacked = [];
  for (const contract of [...deployed].reverse()) {
    emitProgress({
      requestId: context.requestId,
      batchId: context.batchId,
      contractId: contract.contractId,
      contractName: contract.contractName,
      status: 'rolling-back',
      detail: `Rolling back ${contract.contractName}`,
    });
    rollbacked.push(contract.contractName);
  }
  return rollbacked;
}

export async function deployBatchContracts(request, { signal } = {}) {
  const span = createSpan('soroban.deploy.batch', {
    'deploy.batch_id': request.batchId || `batch-${Date.now()}`,
    'deploy.contracts_count': request.contracts?.length || 0,
    'deploy.request_id': request.requestId,
  });

  try {
    const normalized = validateBatchContracts(request.contracts || []);
    const ordered = topoSortContracts(normalized);
    const state = readState();
    const deploymentId = request.batchId || `batch-${Date.now()}`;
    const startedAt = new Date().toISOString();

    state.activeDeployments.push({
      deploymentId,
      startedAt,
      contracts: ordered.map((contract) => contract.id),
    });
    writeState(state);

    appendLog({
      deploymentId,
      startedAt,
      status: 'started',
      contracts: ordered,
    });
    emitProgress({
      requestId: request.requestId,
      batchId: deploymentId,
      status: 'deploying',
      detail: `Starting batch deployment of ${ordered.length} contracts`,
    });

    const deployed = [];

    try {
      for (const contract of ordered) {
        let attempt = 0;
        let lastError = null;
        while (attempt < 3) {
          attempt += 1;
          emitProgress({
            requestId: request.requestId,
            batchId: deploymentId,
            contractId: contract.id,
            contractName: contract.contractName,
            status: 'deploying',
            detail: `Deploying ${contract.contractName} attempt ${attempt}/3`,
          });
          try {
            const result = await deployContract(contract, {
              signal,
              onProgress: (_status, detail) =>
                emitProgress({
                  requestId: request.requestId,
                  batchId: deploymentId,
                  contractId: contract.id,
                  contractName: contract.contractName,
                  status: 'deploying',
                  detail,
                }),
            });

            const record = {
              ...contract,
              contractId: result.contractId,
              status: 'deployed',
              deployedAt: new Date().toISOString(),
            };
            deployed.push(record);
            emitProgress({
              requestId: request.requestId,
              batchId: deploymentId,
              contractId: contract.id,
              contractName: contract.contractName,
              status: 'deployed',
              detail: `Deployed ${contract.contractName}`,
            });
            lastError = null;
            break;
          } catch (error) {
            lastError = error;
            if (attempt >= 3) {
              throw error;
            }
          }
        }

        if (lastError) {
          throw lastError;
        }
      }

      state.activeDeployments = state.activeDeployments.filter(
        (item) => item.deploymentId !== deploymentId
      );
      state.history.push({
        deploymentId,
        startedAt,
        endedAt: new Date().toISOString(),
        status: 'success',
        contracts: deployed,
      });
      writeState(state);
      appendLog({ deploymentId, status: 'success', contracts: deployed });
      emitProgress({
        requestId: request.requestId,
        batchId: deploymentId,
        status: 'success',
        detail: 'Batch deployment completed successfully',
      });

      const completedAt = new Date().toISOString();
      setSpanAttributes(span, {
        'deploy.completed_at': completedAt,
        'deploy.deployed_count': deployed.length,
      });

      return {
        success: true,
        status: 'success',
        batchId: deploymentId,
        contracts: deployed,
        deployments: deployed,
        startedAt,
        completedAt,
      };
    } catch (error) {
      setSpanAttributes(span, {
        error: true,
        'error.message': error.message,
      });
      span.setStatus({ code: 2, message: error.message });

      alertManager.checkDeploymentFailure(deploymentId, error);

      await rollbackContracts(deployed, {
        requestId: request.requestId,
        batchId: deploymentId,
      });
      state.activeDeployments = state.activeDeployments.filter(
        (item) => item.deploymentId !== deploymentId
      );
      state.history.push({
        deploymentId,
        startedAt,
        endedAt: new Date().toISOString(),
        status: 'failed',
        error: error.message,
        contracts: deployed,
      });
      writeState(state);
      appendLog({
        deploymentId,
        status: 'failed',
        error: error.message,
        contracts: deployed,
      });
      emitProgress({
        requestId: request.requestId,
        batchId: deploymentId,
        status: 'failed',
        detail: error.message,
      });
      throw error;
    }
  } finally {
    span.end();
  }
}

export function getDeploymentState() {
  return readState();
}

export { deployProgressBus, topoSortContracts };
