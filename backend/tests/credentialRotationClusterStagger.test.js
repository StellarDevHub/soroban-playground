// Unit tests for the cluster-staggered rotation + dual-credential fallback
// layer added on top of the existing automated secret rotation engine
// (issue #738, backend/src/services/credentialRotationService.js). That
// engine already gives one process atomic rotation with rollback
// (credentialRotation.test.js covers that); these tests cover what it did
// not have: a readiness check gating the swap, a distributed lock so the
// swap is staggered across instances rather than simultaneous, a
// per-instance version/audit record, and an explicit current->previous
// fallback helper for a consumer whose auth against the new secret hasn't
// caught up yet.

const mockAlert = jest.fn();
jest.mock('../src/utils/alerting.js', () => ({
  __esModule: true,
  alertManager: { alert: (...args) => mockAlert(...args) },
  AlertManager: class {},
}));

// The real lock manager dials a live Redis connection; stand in with an
// "acquire immediately" implementation so these tests exercise the
// readiness-check / apply-rotation handshake without needing Redis.
jest.mock('../src/utils/redlock.ts', () => ({
  DistributedLockManager: jest.fn().mockImplementation(() => ({
    using: async (_resource, _ttlMs, fn) =>
      fn({ resource: _resource, value: 'x', validityTime: 1000 }),
  })),
}));

import { credentialRotationService } from '../src/services/credentialRotationService.js';
import {
  registerRotationTarget,
  rotateCredential,
  getCredentialWithFallback,
  _resetRotationTestState,
} from '../src/services/credentialRotationService.js';

// Identity-transform stub KEK — real KMS wrap/unwrap is exercised by
// credentialRotation.test.js's own coverage, not re-tested here.
const stubKek = { wrap: async (dek) => dek, unwrap: async (blob) => blob };

describe('credential rotation: cluster stagger, readiness gating, audit', () => {
  beforeEach(async () => {
    mockAlert.mockClear();
    _resetRotationTestState();
    credentialRotationService.store.clear();
    credentialRotationService.previous.clear();
    credentialRotationService.listeners.clear();
    await credentialRotationService.configure({
      kekProvider: stubKek,
      initial: { database: 'postgres://old' },
    });
  });

  afterEach(() => credentialRotationService.stop());

  it('rejects rotating a kind with no registered target', async () => {
    await expect(rotateCredential('redis', 'redis://new')).rejects.toThrow(
      /No rotation target registered/
    );
  });

  it('runs the readiness check before applying the rotation, and applies it via the existing onRotate hook', async () => {
    const order = [];
    const applyRotation = jest.fn(async (secret) => {
      order.push(['applied', secret]);
    });
    registerRotationTarget('database', {
      readinessCheck: async (secret) => {
        order.push(['checked', secret]);
      },
      applyRotation,
    });

    const audit = await rotateCredential('database', 'postgres://new');

    expect(order).toEqual([
      ['checked', 'postgres://new'],
      ['applied', 'postgres://new'],
    ]);
    expect(await credentialRotationService.getCredential('database')).toBe(
      'postgres://new'
    );
    expect(audit.kind).toBe('database');
    expect(audit.version).toBe(1);
    expect(typeof audit.instance).toBe('string');
  });

  it('does not touch the stored credential if the readiness check rejects', async () => {
    const applyRotation = jest.fn();
    registerRotationTarget('database', {
      readinessCheck: async () => {
        throw new Error('candidate unreachable');
      },
      applyRotation,
    });

    await expect(rotateCredential('database', 'postgres://bad')).rejects.toThrow(
      'candidate unreachable'
    );
    expect(applyRotation).not.toHaveBeenCalled();
    expect(await credentialRotationService.getCredential('database')).toBe(
      'postgres://old'
    );
  });

  it('increments the version on each successful rotation', async () => {
    registerRotationTarget('database', { applyRotation: jest.fn() });

    const first = await rotateCredential('database', 'postgres://v2');
    const second = await rotateCredential('database', 'postgres://v3');

    expect(first.version).toBe(1);
    expect(second.version).toBe(2);
  });

  it('getCredentialWithFallback returns current when verify passes', async () => {
    const verify = jest.fn().mockResolvedValue(undefined);
    const value = await getCredentialWithFallback('database', verify);
    expect(value).toBe('postgres://old');
    expect(verify).toHaveBeenCalledWith('postgres://old');
  });

  it('getCredentialWithFallback falls back to the previous secret when the current one fails verification', async () => {
    registerRotationTarget('database', { applyRotation: jest.fn() });
    await rotateCredential('database', 'postgres://not-yet-valid-upstream');

    const verify = jest.fn(async (value) => {
      if (value === 'postgres://old') return; // the previous secret still works
      throw new Error('auth rejected');
    });

    const value = await getCredentialWithFallback('database', verify);
    expect(value).toBe('postgres://old');
    expect(verify).toHaveBeenNthCalledWith(1, 'postgres://not-yet-valid-upstream');
    expect(verify).toHaveBeenNthCalledWith(2, 'postgres://old');
  });

  it('getCredentialWithFallback rethrows when neither current nor previous verify', async () => {
    const verify = jest.fn().mockRejectedValue(new Error('auth rejected'));
    await expect(
      getCredentialWithFallback('database', verify)
    ).rejects.toThrow('auth rejected');
  });

  it('getCredentialWithFallback throws a clear error for an unknown credential', async () => {
    await expect(getCredentialWithFallback('nonexistent')).rejects.toThrow(
      /Unknown credential/
    );
  });

  it('re-registering a target replaces the previous listener rather than stacking it', async () => {
    const firstApply = jest.fn();
    const secondApply = jest.fn();
    registerRotationTarget('database', { applyRotation: firstApply });
    registerRotationTarget('database', { applyRotation: secondApply });

    await rotateCredential('database', 'postgres://v2');

    expect(firstApply).not.toHaveBeenCalled();
    expect(secondApply).toHaveBeenCalledTimes(1);
  });
});
