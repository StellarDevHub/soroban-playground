// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

/**
 * Explicit fail-open vs fail-closed policy per rate-limit scope, so the
 * choice is encoded once rather than left as an unconditional "fail open"
 * everywhere a Redis/Lua error happens to be caught.
 *
 * Mutating/costly/privileged routes (compile, deploy, invoke, oracle, admin)
 * fail CLOSED: if the limiter itself can't be checked, letting the request
 * through would let abuse spend real compute/XLM/privilege exactly when the
 * system is least able to absorb it (the scenario this rate limiter exists
 * to prevent). Low-risk read/global routes fail OPEN, since blocking reads
 * because Redis hiccuped would turn a cache-layer outage into a full outage.
 */
export const FAIL_CLOSED_SCOPES = new Set([
  'compile',
  'deploy',
  'invoke',
  'oracle',
  'admin',
]);

export function resolveFailurePolicy(scope) {
  return FAIL_CLOSED_SCOPES.has(scope) ? 'closed' : 'open';
}
