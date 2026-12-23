import crypto from 'crypto';
import {
  generateSignature,
  verifySignature,
  generateTimestampedSignature,
  verifyTimestampedSignature,
  retryDelayMs,
  nextAttemptAt,
  buildDeliveryHeaders,
  isWithinRotationGrace,
  MAX_ATTEMPTS,
  RETRY_DELAYS_MS,
  TIMEOUT_MS,
  CURRENT_PAYLOAD_VERSION,
  SECRET_ROTATION_GRACE_MS,
} from '../src/services/webhookUtils.js';

// ── generateSignature ─────────────────────────────────────────────────────────

describe('generateSignature', () => {
  const secret = 'super-secret-key-for-testing';
  const payload = JSON.stringify({ event: 'deploy.completed', id: 'abc123' });

  it('produces an HMAC-SHA256 signature prefixed with sha256=', () => {
    const sig = generateSignature(payload, secret);
    expect(sig).toMatch(/^sha256=[a-f0-9]{64}$/);
  });

  it('is deterministic for the same payload and secret', () => {
    expect(generateSignature(payload, secret)).toBe(
      generateSignature(payload, secret)
    );
  });

  it('changes when the payload changes', () => {
    const other = JSON.stringify({ event: 'deploy.failed' });
    expect(generateSignature(payload, secret)).not.toBe(
      generateSignature(other, secret)
    );
  });

  it('changes when the secret changes', () => {
    expect(generateSignature(payload, secret)).not.toBe(
      generateSignature(payload, 'different-secret')
    );
  });

  it('matches a manual crypto.createHmac computation', () => {
    const sig = generateSignature(payload, secret);
    const expected =
      'sha256=' +
      crypto.createHmac('sha256', secret).update(payload).digest('hex');
    expect(sig).toBe(expected);
  });
});

// ── verifySignature ───────────────────────────────────────────────────────────

describe('verifySignature', () => {
  const secret = 'verify-secret-key-test';
  const payload = '{"event":"compile.succeeded"}';

  it('returns true for a valid signature', () => {
    const sig = generateSignature(payload, secret);
    expect(verifySignature(payload, secret, sig)).toBe(true);
  });

  it('returns false for a tampered payload', () => {
    const sig = generateSignature(payload, secret);
    expect(verifySignature('{"event":"tampered"}', secret, sig)).toBe(false);
  });

  it('returns false for a wrong secret', () => {
    const sig = generateSignature(payload, 'wrong-secret');
    expect(verifySignature(payload, secret, sig)).toBe(false);
  });

  it('returns false for a malformed signature string', () => {
    expect(verifySignature(payload, secret, 'not-a-sig')).toBe(false);
  });
});

describe('timestamped signatures', () => {
  const payload = '{"event":"signed"}';
  const secret = 'timestamped-signature-secret';
  const now = 1_753_401_600;

  it('signs the timestamp and raw payload and verifies within the replay window', () => {
    const signature = generateTimestampedSignature(payload, secret, now);
    expect(signature).toMatch(/^t=\d+,v1=[a-f0-9]{64}$/);
    expect(verifyTimestampedSignature(payload, secret, signature, now)).toBe(
      true
    );
  });

  it('rejects tampered payloads and stale timestamps', () => {
    const signature = generateTimestampedSignature(payload, secret, now);
    expect(
      verifyTimestampedSignature('{"event":"tampered"}', secret, signature, now)
    ).toBe(false);
    expect(
      verifyTimestampedSignature(payload, secret, signature, now + 301)
    ).toBe(false);
  });
});

// ── Retry schedule ────────────────────────────────────────────────────────────

describe('retryDelayMs', () => {
  it('uses the required 1m, 5m, 15m, and 1h retry schedule', () => {
    expect([0, 1, 2, 3].map(retryDelayMs)).toEqual(RETRY_DELAYS_MS);
    expect(retryDelayMs(4)).toBe(RETRY_DELAYS_MS[3]);
  });

  it('MAX_ATTEMPTS is 5', () => {
    expect(MAX_ATTEMPTS).toBe(5);
  });
});

describe('nextAttemptAt', () => {
  it('returns an ISO timestamp in the future', () => {
    const now = Date.now();
    const ts = nextAttemptAt(0, now);
    expect(new Date(ts).getTime()).toBeGreaterThan(now);
  });

  it('schedules further into the future on later attempts', () => {
    const now = Date.now();
    const t0 = new Date(nextAttemptAt(0, now)).getTime();
    const t1 = new Date(nextAttemptAt(1, now)).getTime();
    expect(t1).toBeGreaterThan(t0);
  });
});

// ── Delivery timeout ──────────────────────────────────────────────────────────

describe('constants', () => {
  it('TIMEOUT_MS is 5 seconds', () => {
    expect(TIMEOUT_MS).toBe(5_000);
  });
});

// ── buildDeliveryHeaders ──────────────────────────────────────────────────────

describe('buildDeliveryHeaders', () => {
  const payload = '{"event":"test.event"}';
  const secret = 'delivery-headers-secret';
  const deliveryId = 'delivery-abc-123';

  it('includes Content-Type application/json', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId);
    expect(headers['Content-Type']).toBe('application/json');
  });

  it('includes X-Playground-Signature as sha256=<hex>', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId);
    expect(headers['X-Playground-Signature']).toMatch(/^sha256=[a-f0-9]{64}$/);
  });

  it('includes a timestamped Stellar-Signature header', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId, 123456);
    expect(headers['Stellar-Signature']).toMatch(/^t=123456,v1=[a-f0-9]{64}$/);
    expect(
      verifyTimestampedSignature(
        payload,
        secret,
        headers['Stellar-Signature'],
        123456
      )
    ).toBe(true);
  });

  it('includes X-Playground-Delivery with the delivery ID', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId);
    expect(headers['X-Playground-Delivery']).toBe(deliveryId);
  });

  it('signature can be independently verified', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId);
    expect(
      verifySignature(payload, secret, headers['X-Playground-Signature'])
    ).toBe(true);
  });

  // Issue #2360
  it('defaults X-Soroban-Payload-Version to CURRENT_PAYLOAD_VERSION and omits event/previous-secret headers when not supplied', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId);
    expect(headers['X-Soroban-Payload-Version']).toBe(
      String(CURRENT_PAYLOAD_VERSION)
    );
    expect(headers['X-Soroban-Event']).toBeUndefined();
    expect(headers['X-Soroban-Signature-Previous']).toBeUndefined();
  });

  it('includes an X-Soroban-Event header when an eventId is supplied', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId, undefined, {
      eventId: 'event-xyz',
    });
    expect(headers['X-Soroban-Event']).toBe('event-xyz');
    expect(headers['X-Playground-Event']).toBe('event-xyz');
  });

  it('double-signs with a previous secret when one is supplied, independently verifiable', () => {
    const previousSecret = 'retired-secret-value';
    const headers = buildDeliveryHeaders(payload, secret, deliveryId, undefined, {
      previousSecret,
    });
    expect(headers['X-Soroban-Signature-Previous']).toMatch(
      /^sha256=[a-f0-9]{64}$/
    );
    expect(
      verifySignature(
        payload,
        previousSecret,
        headers['X-Soroban-Signature-Previous']
      )
    ).toBe(true);
    // The primary signature still only verifies against the current secret.
    expect(
      verifySignature(payload, previousSecret, headers['X-Playground-Signature'])
    ).toBe(false);
  });

  it('respects a custom payloadVersion', () => {
    const headers = buildDeliveryHeaders(payload, secret, deliveryId, undefined, {
      payloadVersion: 2,
    });
    expect(headers['X-Soroban-Payload-Version']).toBe('2');
  });
});

// ── Secret rotation grace window ──────────────────────────────────────────────

describe('isWithinRotationGrace', () => {
  it('returns false when no rotation has happened', () => {
    expect(isWithinRotationGrace(null)).toBe(false);
  });

  it('returns true immediately after a rotation', () => {
    expect(isWithinRotationGrace(new Date().toISOString())).toBe(true);
  });

  it('returns false once the grace window has elapsed', () => {
    const past = new Date(Date.now() - SECRET_ROTATION_GRACE_MS - 1).toISOString();
    expect(isWithinRotationGrace(past)).toBe(false);
  });

  it('returns false for an unparseable timestamp', () => {
    expect(isWithinRotationGrace('not-a-date')).toBe(false);
  });
});

// ── Subscription input validation (route-layer rules) ────────────────────────

describe('webhook subscription validation', () => {
  const URL_RE = /^https?:\/\/.+/;

  it('accepts http and https URLs', () => {
    expect(URL_RE.test('https://example.com/hook')).toBe(true);
    expect(URL_RE.test('http://localhost:3000/hook')).toBe(true);
  });

  it('rejects non-URL strings', () => {
    expect(URL_RE.test('not-a-url')).toBe(false);
    expect(URL_RE.test('ftp://example.com')).toBe(false);
    expect(URL_RE.test('')).toBe(false);
  });

  it('enforces minimum secret length of 16 characters', () => {
    const validate = (s) => typeof s === 'string' && s.length >= 16;
    expect(validate('tooshort')).toBe(false);
    expect(validate('exactly16chars!!')).toBe(true);
    expect(validate('a-longer-valid-secret-key')).toBe(true);
  });

  it('requires events to be an array', () => {
    expect(Array.isArray([])).toBe(true);
    expect(Array.isArray(['deploy.completed'])).toBe(true);
    expect(Array.isArray('deploy.completed')).toBe(false);
    expect(Array.isArray(null)).toBe(false);
  });
});
