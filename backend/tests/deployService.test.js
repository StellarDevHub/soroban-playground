import { EventEmitter } from 'events';
import { jest } from '@jest/globals';

let deploymentState = { activeDeployments: [], history: [] };

const mockFs = {
  mkdirSync: jest.fn(),
  existsSync: jest.fn(() => true),
  readFileSync: jest.fn(() => `${JSON.stringify(deploymentState)}\n`),
  writeFileSync: jest.fn((_filePath, contents) => {
    deploymentState = JSON.parse(contents);
  }),
  appendFileSync: jest.fn(),
};

const mockSpawn = jest.fn();

const mockSpan = {
  end: jest.fn(),
  setStatus: jest.fn(),
};

const mockAlertManager = {
  checkDeploymentFailure: jest.fn(),
};

jest.mock('fs', () => ({
  default: mockFs,
  ...mockFs,
}));

jest.mock('child_process', () => ({
  spawn: mockSpawn,
}));

jest.mock('../src/utils/tracing.js', () => ({
  createSpan: jest.fn(() => mockSpan),
  setSpanAttributes: jest.fn(),
  addSpanEvent: jest.fn(),
  injectTraceContext: jest.fn((env) => env),
}));

jest.mock('../src/utils/alerting.js', () => ({
  alertManager: mockAlertManager,
}));

// Real setNX/get/delete semantics (in-memory), so the per-account nonce
// lock (#2353) is actually exercised rather than trivially stubbed.
let redisLockStore = new Map();
const mockRedisService = {
  setNX: jest.fn(async (key, value) => {
    if (redisLockStore.has(key)) return null;
    redisLockStore.set(key, value);
    return 'OK';
  }),
  get: jest.fn(async (key) =>
    redisLockStore.has(key) ? redisLockStore.get(key) : null
  ),
  delete: jest.fn(async (key) => {
    redisLockStore.delete(key);
    return 1;
  }),
};

jest.mock('../src/services/redisService.js', () => ({
  default: mockRedisService,
  ...mockRedisService,
}));

// Read once at module load by deployService.js; set before require() so the
// nonce-lock poll loop in the serialization tests below runs fast.
process.env.DEPLOY_NONCE_LOCK_POLL_MS = '10';

const {
  deployBatchContracts,
  deployContract,
  getDeploymentState,
  isSequenceMismatchError,
  validateDeployContract,
} = require('../src/services/deployService.js');

function createChildProcess() {
  const child = new EventEmitter();
  child.stdout = new EventEmitter();
  child.stderr = new EventEmitter();
  child.kill = jest.fn();
  return child;
}

function queueSuccessfulClose(child, contractId) {
  setImmediate(() => {
    child.stdout.emit('data', Buffer.from(contractId));
    child.emit('close', 0);
  });
}

describe('deployService', () => {
  beforeEach(() => {
    deploymentState = { activeDeployments: [], history: [] };
    redisLockStore = new Map();
    jest.clearAllMocks();
    mockFs.existsSync.mockReturnValue(true);
  });

  it('validates deploy contracts before spawning the CLI', () => {
    expect(() =>
      validateDeployContract({
        contractName: 'demo',
        wasmPath: '/tmp/demo.wasm',
        sourceAccount: 'GABC123',
      })
    ).not.toThrow();

    mockFs.existsSync.mockReturnValue(false);
    expect(() =>
      validateDeployContract({
        contractName: 'demo',
        wasmPath: '/missing/demo.wasm',
        sourceAccount: 'GABC123',
      })
    ).toThrow(/WASM file does not exist/);
  });

  it('captures stdout and emits progress during a successful deploy', async () => {
    const child = createChildProcess();
    mockSpawn.mockReturnValue(child);

    const onProgress = jest.fn();
    const promise = deployContract(
      {
        contractName: 'demo',
        id: 'demo-contract',
        wasmPath: '/tmp/demo.wasm',
        sourceAccount: 'GABC123',
        network: 'testnet',
      },
      { onProgress }
    );

    child.stdout.emit('data', Buffer.from('C'.repeat(56)));
    child.stderr.emit('data', Buffer.from('cli warning'));
    child.emit('close', 0);

    await expect(promise).resolves.toMatchObject({
      contractId: 'C'.repeat(56),
      stdout: 'C'.repeat(56),
      stderr: 'cli warning',
    });
    expect(onProgress).toHaveBeenCalledWith('deploying', 'C'.repeat(56));
    expect(onProgress).toHaveBeenCalledWith('deploying', 'cli warning');
  });

  it('surfaces CLI failures with captured output', async () => {
    const child = createChildProcess();
    mockSpawn.mockReturnValue(child);

    const promise = deployContract({
      contractName: 'demo',
      id: 'demo-contract',
      wasmPath: '/tmp/demo.wasm',
      sourceAccount: 'GABC123',
      network: 'testnet',
    });

    child.stderr.emit('data', Buffer.from('deployment exploded'));
    child.emit('close', 17);

    await expect(promise).rejects.toMatchObject({
      code: 17,
      stderr: 'deployment exploded',
    });
  });

  it('deploys a batch in dependency order and persists success state', async () => {
    mockSpawn
      .mockImplementationOnce(() => {
        const child = createChildProcess();
        queueSuccessfulClose(child, 'C'.repeat(56));
        return child;
      })
      .mockImplementationOnce(() => {
        const child = createChildProcess();
        queueSuccessfulClose(child, 'D'.repeat(56));
        return child;
      });

    const result = await deployBatchContracts({
      requestId: 'request-1',
      batchId: 'batch-1',
      contracts: [
        {
          id: 'base',
          contractName: 'base',
          wasmPath: '/tmp/base.wasm',
          sourceAccount: 'GABC123',
        },
        {
          id: 'derived',
          contractName: 'derived',
          wasmPath: '/tmp/derived.wasm',
          sourceAccount: 'GABC123',
          dependencies: ['base'],
        },
      ],
    });

    expect(result.contracts.map((contract) => contract.id)).toEqual([
      'base',
      'derived',
    ]);
    expect(mockSpawn).toHaveBeenCalledTimes(2);
    expect(getDeploymentState().history).toHaveLength(1);
    expect(getDeploymentState().history[0]).toMatchObject({
      deploymentId: 'batch-1',
      status: 'success',
    });
  });

  it('records failed batch deployments and notifies alerting', async () => {
    mockSpawn.mockImplementation(() => {
      const child = createChildProcess();
      setImmediate(() => {
        child.stderr.emit('data', Buffer.from('bad deploy'));
        child.emit('close', 1);
      });
      return child;
    });

    const promise = deployBatchContracts({
      requestId: 'request-2',
      batchId: 'batch-2',
      contracts: [
        {
          id: 'solo',
          contractName: 'solo',
          wasmPath: '/tmp/solo.wasm',
          sourceAccount: 'GABC123',
        },
      ],
    });

    await expect(promise).rejects.toThrow(/bad deploy/);
    expect(mockAlertManager.checkDeploymentFailure).toHaveBeenCalledWith(
      'batch-2',
      expect.objectContaining({ message: 'bad deploy' })
    );
    expect(getDeploymentState().history[0]).toMatchObject({
      deploymentId: 'batch-2',
      status: 'failed',
      error: 'bad deploy',
    });
  });

  it('automatically fee-bumps and resubmits a stalled CLI deployment', async () => {
    const firstChild = createChildProcess();
    const secondChild = createChildProcess();

    mockSpawn.mockReturnValueOnce(firstChild).mockImplementationOnce(() => {
      queueSuccessfulClose(secondChild, 'E'.repeat(56));
      return secondChild;
    });

    let feeCalls = 0;
    const mockFetch = jest.fn().mockImplementation(async () => {
      feeCalls += 1;
      return {
        ok: true,
        json: async () => ({
          last_ledger_base_fee: '100',
          fee_charged: { p90: feeCalls === 1 ? '200' : '500' },
          max_fee: { p90: feeCalls === 1 ? '250' : '600' },
        }),
      };
    });

    const onProgress = jest.fn();
    const onFeeBump = jest.fn();

    const result = await deployContract(
      {
        contractName: 'stalled-demo',
        id: 'stalled-demo',
        wasmPath: '/tmp/stalled.wasm',
        sourceAccount: 'GABC123',
        network: 'testnet',
        feeBump: {
          stallTimeoutMs: 25,
          maxBumps: 2,
          fetchImpl: mockFetch,
          onFeeBump,
        },
      },
      { onProgress }
    );

    expect(result).toMatchObject({
      contractId: 'E'.repeat(56),
      fee: 600,
      feeBumps: 1,
    });
    expect(mockSpawn).toHaveBeenCalledTimes(2);
    expect(mockSpawn.mock.calls[0][1]).toContain('--fee');
    expect(mockSpawn.mock.calls[0][1]).toContain('250');
    expect(mockSpawn.mock.calls[1][1]).toContain('600');
    expect(onFeeBump).toHaveBeenCalledTimes(1);
    expect(onProgress).toHaveBeenCalledWith(
      'fee-bumping',
      expect.stringContaining('250 to 600')
    );
  });

  describe('deploy sequence nonce manager (#2353)', () => {
    it('detects the real CLI error shapes for a sequence mismatch', () => {
      expect(isSequenceMismatchError({ stderr: 'tx_bad_seq' })).toBe(true);
      expect(isSequenceMismatchError({ message: 'bad_seq: account X' })).toBe(
        true
      );
      expect(
        isSequenceMismatchError({ message: 'invalid sequence number' })
      ).toBe(true);
      expect(isSequenceMismatchError({ message: 'network unreachable' })).toBe(
        false
      );
    });

    it('serializes concurrent deploys for the same source account', async () => {
      const firstChild = createChildProcess();
      const secondChild = createChildProcess();
      const spawnOrder = [];

      mockSpawn
        .mockImplementationOnce(() => {
          spawnOrder.push('first');
          return firstChild;
        })
        .mockImplementationOnce(() => {
          spawnOrder.push('second');
          return secondChild;
        });

      const contractA = {
        contractName: 'a',
        id: 'a',
        wasmPath: '/tmp/a.wasm',
        sourceAccount: 'GSAME_ACCOUNT',
        network: 'testnet',
      };
      const contractB = {
        contractName: 'b',
        id: 'b',
        wasmPath: '/tmp/b.wasm',
        sourceAccount: 'GSAME_ACCOUNT',
        network: 'testnet',
      };

      const firstPromise = deployContract(contractA);
      await new Promise((resolve) => setImmediate(resolve));
      expect(spawnOrder).toEqual(['first']);

      const secondPromise = deployContract(contractB);
      // Give the second call several lock-poll cycles to (incorrectly, if
      // the bug were present) start its CLI child while the first is still
      // running under the same account.
      await new Promise((resolve) => setTimeout(resolve, 60));
      expect(spawnOrder).toEqual(['first']);
      expect(mockSpawn).toHaveBeenCalledTimes(1);

      queueSuccessfulClose(firstChild, 'A'.repeat(56));
      const firstResult = await firstPromise;
      expect(firstResult.contractId).toBe('A'.repeat(56));

      queueSuccessfulClose(secondChild, 'B'.repeat(56));
      const secondResult = await secondPromise;
      expect(secondResult.contractId).toBe('B'.repeat(56));

      expect(spawnOrder).toEqual(['first', 'second']);
    });

    it('does not serialize deploys for different source accounts', async () => {
      const childA = createChildProcess();
      const childB = createChildProcess();
      mockSpawn.mockReturnValueOnce(childA).mockReturnValueOnce(childB);

      const promiseA = deployContract({
        contractName: 'a',
        id: 'a',
        wasmPath: '/tmp/a.wasm',
        sourceAccount: 'GACCOUNT_ONE',
        network: 'testnet',
      });
      await new Promise((resolve) => setImmediate(resolve));

      const promiseB = deployContract({
        contractName: 'b',
        id: 'b',
        wasmPath: '/tmp/b.wasm',
        sourceAccount: 'GACCOUNT_TWO',
        network: 'testnet',
      });
      await new Promise((resolve) => setImmediate(resolve));

      // Both should have spawned already — different accounts don't share
      // the lock, so neither blocks the other.
      expect(mockSpawn).toHaveBeenCalledTimes(2);

      queueSuccessfulClose(childA, 'A'.repeat(56));
      queueSuccessfulClose(childB, 'B'.repeat(56));
      await Promise.all([promiseA, promiseB]);
    });

    it('retries once on a sequence-mismatch error and succeeds on resync', async () => {
      const firstChild = createChildProcess();
      const secondChild = createChildProcess();

      mockSpawn.mockReturnValueOnce(firstChild).mockImplementationOnce(() => {
        queueSuccessfulClose(secondChild, 'C'.repeat(56));
        return secondChild;
      });

      setImmediate(() => {
        firstChild.stderr.emit('data', Buffer.from('tx_bad_seq'));
        firstChild.emit('close', 1);
      });

      const result = await deployContract({
        contractName: 'seq-demo',
        id: 'seq-demo',
        wasmPath: '/tmp/seq.wasm',
        sourceAccount: 'GSEQ_ACCOUNT',
        network: 'testnet',
      });

      expect(result.contractId).toBe('C'.repeat(56));
      expect(mockSpawn).toHaveBeenCalledTimes(2);
    });

    it('gives up after the sequence-mismatch retry cap and surfaces the error', async () => {
      // One real attempt plus SEQUENCE_MISMATCH_MAX_RETRIES (2) retries = 3.
      const children = [
        createChildProcess(),
        createChildProcess(),
        createChildProcess(),
      ];
      mockSpawn
        .mockReturnValueOnce(children[0])
        .mockReturnValueOnce(children[1])
        .mockReturnValueOnce(children[2]);

      for (const child of children) {
        setImmediate(() => {
          child.stderr.emit('data', Buffer.from('tx_bad_seq'));
          child.emit('close', 1);
        });
      }

      await expect(
        deployContract({
          contractName: 'seq-fail-demo',
          id: 'seq-fail-demo',
          wasmPath: '/tmp/seq-fail.wasm',
          sourceAccount: 'GSEQ_FAIL_ACCOUNT',
          network: 'testnet',
        })
      ).rejects.toThrow(/tx_bad_seq/);

      expect(mockSpawn).toHaveBeenCalledTimes(3);
    });
  });
});
