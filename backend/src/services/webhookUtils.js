// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT
//
// Pure utility functions for the webhook engine — no database or I/O imports,
// so they can be imported and tested in isolation without mocking side-effects.

import crypto from 'crypto';

export const MAX_ATTEMPTS = 5;
export const RETRY_DELAYS_MS = [60_000, 300_000, 900_000, 3_600_000];
export const TIMEOUT_MS = 5_000;
export const SIGNATURE_TOLERANCE_SECONDS = 300;

// Current outbound webhook payload schema version. Bump this when the shape
// of `data` in an outbound payload changes incompatibly; DLQ/manual replay
// of an older delivery then flags itself as stale instead of silently
// delivering a payload shaped for a version the receiver no longer expects.
export const CURRENT_PAYLOAD_VERSION = 1;

// Window after a secret rotation during which deliveries are still
// double-signed with the retired secret, so a receiver that has not yet
// picked up the new secret keeps validating.
export const SECRET_ROTATION_GRACE_MS = 24 * 60 * 60 * 1000;

export function isWithinRotationGrace(
  secretRotatedAt,
  nowMs = Date.now(),
  graceMs = SECRET_ROTATION_GRACE_MS
) {
  if (!secretRotatedAt) return false;
  const rotatedAtMs = new Date(secretRotatedAt).getTime();
  if (!Number.isFinite(rotatedAtMs)) return false;
  return nowMs - rotatedAtMs <= graceMs;
}

// Generate the HMAC-SHA256 signature for a webhook payload.
// Format: "sha256=<hex-digest>" — matches GitHub's webhook signature scheme.
export function generateSignature(payload, secret) {
  return (
    'sha256=' +
    crypto.createHmac('sha256', secret).update(payload).digest('hex')
  );
}

// Verify a received signature against the expected one using a timing-safe comparison.
export function verifySignature(payload, secret, received) {
  const expected = generateSignature(payload, secret);
  try {
    return crypto.timingSafeEqual(
      Buffer.from(expected, 'utf8'),
      Buffer.from(received, 'utf8')
    );
  } catch {
    return false;
  }
}

export function generateTimestampedSignature(payload, secret, timestamp) {
  const signature = crypto
    .createHmac('sha256', secret)
    .update(`${timestamp}.${payload}`)
    .digest('hex');
  return `t=${timestamp},v1=${signature}`;
}

export function verifyTimestampedSignature(
  payload,
  secret,
  received,
  nowSeconds = Math.floor(Date.now() / 1000)
) {
  if (!received || !secret) return false;
  const match = /^t=(\d+),v1=([a-f0-9]{64})$/.exec(received);
  if (!match) return false;
  const timestamp = Number(match[1]);
  if (
    !Number.isSafeInteger(timestamp) ||
    Math.abs(nowSeconds - timestamp) > SIGNATURE_TOLERANCE_SECONDS
  ) {
    return false;
  }
  const expected = generateTimestampedSignature(payload, secret, timestamp);
  return crypto.timingSafeEqual(
    Buffer.from(expected.slice(expected.indexOf('v1=') + 3), 'hex'),
    Buffer.from(match[2], 'hex')
  );
}

// Schedule the four configured retries, then continue using the final delay.
export function retryDelayMs(attempt) {
  return RETRY_DELAYS_MS[
    Math.min(Math.max(attempt, 0), RETRY_DELAYS_MS.length - 1)
  ];
}

// Return an ISO-string timestamp for when the next retry should be scheduled.
export function nextAttemptAt(attempt, nowMs = Date.now()) {
  return new Date(nowMs + retryDelayMs(attempt)).toISOString();
}

// Build the custom webhook headers for a single delivery.
export function buildDeliveryHeaders(
  payload,
  secret,
  deliveryId,
  timestamp = Math.floor(Date.now() / 1000),
  options = {}
) {
  const { eventId = null, payloadVersion = CURRENT_PAYLOAD_VERSION, previousSecret = null } =
    options;

  const signature = generateSignature(payload, secret);
  const headers = {
    'Content-Type': 'application/json',
    'Stellar-Signature': generateTimestampedSignature(
      payload,
      secret,
      timestamp
    ),
    'X-Soroban-Signature': signature,
    'X-Playground-Signature': signature,
    'X-Soroban-Delivery': deliveryId,
    'X-Playground-Delivery': deliveryId,
    'X-Soroban-Payload-Version': String(payloadVersion),
  };

  if (eventId) {
    headers['X-Soroban-Event'] = eventId;
    headers['X-Playground-Event'] = eventId;
  }

  // During the rotation grace window, double-sign with the retired secret
  // too so a receiver that has not yet picked up the new one still verifies.
  if (previousSecret) {
    headers['X-Soroban-Signature-Previous'] = generateSignature(
      payload,
      previousSecret
    );
  }

  return headers;
}
