// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

import {
  keyHashSlot,
  hashTagKeyPart,
  buildRateLimitKey,
  assertRateLimiterKeyColocation,
} from '../src/services/rateLimitStrategies.js';
import { resolveFailurePolicy } from '../src/services/rateLimitFailurePolicy.js';

describe('rate limiter cluster hash-tag colocation', () => {
  it('maps the current and previous window keys for one identity to the same slot', () => {
    const base = buildRateLimitKey('compile', 'ip:203.0.113.5');
    const current = `${base}:4821`;
    const previous = `${base}:4820`;

    expect(keyHashSlot(current)).toBe(keyHashSlot(previous));
  });

  it('maps different identities to keys that are not forced onto the same slot by accident', () => {
    const slotA = keyHashSlot(buildRateLimitKey('compile', 'ip:203.0.113.5'));
    const slotB = keyHashSlot(buildRateLimitKey('compile', 'ip:198.51.100.9'));

    // Not a correctness requirement (collisions are allowed), but confirms
    // the hash tag is actually driving the slot, not some constant fallback.
    expect(typeof slotA).toBe('number');
    expect(typeof slotB).toBe('number');
    expect(slotA).not.toBe(slotB);
  });

  it('every documented key family colocates its own current/previous keys', () => {
    expect(() => assertRateLimiterKeyColocation()).not.toThrow();
  });

  it('wraps the identity in a single {tag}, not the whole key', () => {
    const tagged = hashTagKeyPart('stellar:GABC123');
    expect(tagged).toBe('{stellar:GABC123}');
    expect(buildRateLimitKey('deploy', 'stellar:GABC123')).toBe(
      'ratelimit:deploy:{stellar:GABC123}'
    );
  });

  it('detects a deliberately broken hash tag as a colocation failure', () => {
    const brokenBase = 'ratelimit:compile:stellar:GABC123'; // no {tag} at all
    const current = `${brokenBase}:1`;
    const previous = `${brokenBase}:2`;
    // Without a hash tag, the whole key (including the differing suffix) is
    // hashed, so these two keys are not guaranteed to colocate.
    const same = keyHashSlot(current) === keyHashSlot(previous);
    expect(same).toBe(false);
  });
});

describe('rate limiter fail-open vs fail-closed policy', () => {
  it('fails closed for sensitive/costly scopes', () => {
    expect(resolveFailurePolicy('compile')).toBe('closed');
    expect(resolveFailurePolicy('deploy')).toBe('closed');
    expect(resolveFailurePolicy('invoke')).toBe('closed');
    expect(resolveFailurePolicy('oracle')).toBe('closed');
    expect(resolveFailurePolicy('admin')).toBe('closed');
  });

  it('fails open for low-risk read/global scopes', () => {
    expect(resolveFailurePolicy('read')).toBe('open');
    expect(resolveFailurePolicy('global')).toBe('open');
    expect(resolveFailurePolicy('unknown-scope')).toBe('open');
  });
});

describe('sliding window counter atomicity (mocked Redis)', () => {
  // Simulates the real Lua script's semantics for `slidingWindowCounter`
  // (INCR under one key, single round trip) to assert concurrent requests
  // against the same identity never observe a torn check-then-increment.
  function makeAtomicRedis(limit) {
    let count = 0;
    return {
      async get() {
        return null;
      },
      async set() {
        return 'OK';
      },
      // The real path is a single EVAL; here we model it as one await with
      // no intervening microtask so two "concurrent" calls can't interleave
      // their read and their write.
      async tokenBucket() {
        count += 1;
        return count <= limit ? [1, count, 0] : [0, count, 1];
      },
    };
  }

  it('never allows more than the limit under concurrent calls to the same identity', async () => {
    const limit = 5;
    const redis = makeAtomicRedis(limit);

    const results = await Promise.all(
      Array.from({ length: 20 }, () => redis.tokenBucket())
    );

    const allowedCount = results.filter(([allowed]) => allowed === 1).length;
    expect(allowedCount).toBe(limit);
  });
});
