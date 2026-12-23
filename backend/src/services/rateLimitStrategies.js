// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

/**
 * CRC16 (XMODEM/CCITT) table per the Redis Cluster key-hashing spec. Used only
 * to self-verify, at startup, that hash-tagged rate-limiter keys colocate —
 * not a general-purpose checksum.
 */
const CRC16_TABLE = (() => {
  const table = new Array(256);
  for (let i = 0; i < 256; i++) {
    let crc = i << 8;
    for (let j = 0; j < 8; j++) {
      crc = crc & 0x8000 ? ((crc << 1) ^ 0x1021) & 0xffff : (crc << 1) & 0xffff;
    }
    table[i] = crc;
  }
  return table;
})();

function crc16(str) {
  let crc = 0;
  for (let i = 0; i < str.length; i++) {
    crc = ((crc << 8) & 0xffff) ^ CRC16_TABLE[((crc >> 8) ^ str.charCodeAt(i)) & 0xff];
  }
  return crc;
}

/**
 * Returns the Redis Cluster hash slot (0-16383) for a key, honoring the
 * `{tag}` hash-tag convention: only the first `{...}` substring is hashed
 * when present, exactly as real Redis Cluster does.
 */
export function keyHashSlot(key) {
  const str = String(key);
  const start = str.indexOf('{');
  if (start !== -1) {
    const end = str.indexOf('}', start + 1);
    if (end !== -1 && end !== start + 1) {
      return crc16(str.slice(start + 1, end)) % 16384;
    }
  }
  return crc16(str) % 16384;
}

/**
 * Wraps the rate-limit identity in a Redis Cluster hash tag so every key
 * family for the same identity (per-IP, per-user, per-route, and the
 * current/previous window keys a single sliding-window check touches) lands
 * on one slot. Without this, `slidingWindowCounter`'s two-key Lua script can
 * CROSSSLOT-fail in cluster mode, and limits can straddle a slot migration.
 */
export function hashTagKeyPart(id) {
  return `{${String(id)}}`;
}

export function buildRateLimitKey(scope, id) {
  return `ratelimit:${scope}:${hashTagKeyPart(id)}`;
}

/**
 * Startup self-check (cluster mode only): confirms that the current/previous
 * window keys `slidingWindowCounter` builds from one hash-tagged base key
 * really do colocate. Throws rather than warns, since a colocation failure
 * means rate limiting will CROSSSLOT-error in production, not just degrade.
 */
export function assertRateLimiterKeyColocation(
  scopes = ['global', 'read', 'compile', 'deploy', 'invoke', 'oracle', 'admin']
) {
  const sampleId = 'startup-colocation-check';
  for (const scope of scopes) {
    const base = buildRateLimitKey(scope, sampleId);
    const slots = [0, 1, 2].map((windowIdx) => keyHashSlot(`${base}:${windowIdx}`));
    const allSame = slots.every((slot) => slot === slots[0]);
    if (!allSame) {
      throw new Error(
        `[RateLimiter] Hash-tag colocation check failed for scope "${scope}": ` +
          `window keys mapped to slots ${JSON.stringify(slots)} instead of one slot`
      );
    }
  }
}

/**
 * Strategy interface for Rate Limiting
 */
export class RateLimitStrategy {
  async check(redisService, key, limit, windowMs) {
    throw new Error('Check method must be implemented');
  }

  getName() {
    throw new Error('getName method must be implemented');
  }
}

export class FixedWindowStrategy extends RateLimitStrategy {
  async check(redisService, key, limit, windowMs) {
    return redisService.checkRateLimit(
      'FixedWindow',
      `rl:fw:${key}`,
      limit,
      windowMs
    );
  }
  getName() {
    return 'FixedWindow';
  }
}

export class SlidingWindowLogStrategy extends RateLimitStrategy {
  async check(redisService, key, limit, windowMs) {
    return redisService.checkRateLimit(
      'SlidingWindowLog',
      `rl:swl:${key}`,
      limit,
      windowMs
    );
  }
  getName() {
    return 'SlidingWindowLog';
  }
}

export class SlidingWindowCounterStrategy extends RateLimitStrategy {
  async check(redisService, key, limit, windowMs) {
    return redisService.checkRateLimit(
      'SlidingWindowCounter',
      `rl:swc:${key}`,
      limit,
      windowMs
    );
  }
  getName() {
    return 'SlidingWindowCounter';
  }
}

/**
 * Token bucket: allows bursts up to `limit` and refills continuously at
 * limit/windowMs, so clients cannot double their quota at window boundaries.
 */
export class TokenBucketStrategy extends RateLimitStrategy {
  async check(redisService, key, limit, windowMs) {
    return redisService.checkRateLimit(
      'TokenBucket',
      `rl:tb:${key}`,
      limit,
      windowMs
    );
  }
  getName() {
    return 'TokenBucket';
  }
}

export const STRATEGIES = {
  FIXED: new FixedWindowStrategy(),
  LOG: new SlidingWindowLogStrategy(),
  COUNTER: new SlidingWindowCounterStrategy(),
  TOKEN_BUCKET: new TokenBucketStrategy(),
};

export const getStrategy = (name) => {
  if (name === 'FixedWindow') return STRATEGIES.FIXED;
  if (name === 'SlidingWindowLog') return STRATEGIES.LOG;
  if (name === 'TokenBucket') return STRATEGIES.TOKEN_BUCKET;
  return STRATEGIES.COUNTER; // Default
};
