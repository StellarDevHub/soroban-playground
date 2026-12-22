# Final Production Gate — Frontend & Backend Solutions

This document specifies the implementation approach for the four Final Production
Readiness Gate issues assigned to this contribution:

- **#2398 — [FRONTEND-305]** Dynamic HTML Injection CSP Nonce Propagation for Rich-Text Surfaces
- **#2395 — [FRONTEND-302]** Multi-Tab Session Synchronization via BroadcastChannel with Leader Election
- **#2393 — [FRONTEND-300]** Call-Graph Layout Web Worker with Transferable Graph Buffers
- **#2367 — [BACKEND-281]** RPC Load Balancer Ledger-Aware Sticky Routing and Health Scoring

Each section describes the root cause, the design of the fix, the affected
files, the test strategy, and the acceptance criteria.

---

## 1. #2398 — Dynamic HTML Injection CSP Nonce Propagation

### Problem

The per-request CSP nonce is applied to server-rendered scripts, but rich-text
surfaces render sanitized HTML client-side through `SafeHtml`
(`frontend/src/components/SafeHtml.tsx`). Those injected nodes have no access
to the request nonce, so a strict CSP either requires `'unsafe-inline'` for
`script-src` or breaks rendering depending on the render path.

### Design

1. **Nonce propagation via React context**
   - Add `CspNonceProvider` / `useCspNonce()` in
     `frontend/src/components/providers/CspNonceProvider.tsx`.
   - Read the nonce from the request in the root server layout
     (`frontend/src/app/layout.tsx`) and pass it to the provider.
   - `SafeHtml` consumes the context and forwards the nonce to the sanitizer
     when it legitimately retains script-bearing nodes.

2. **Script-free sanitizer invariant**
   - Extend `sanitizeHtml` in `frontend/src/lib/sanitize.ts` with an explicit
     `emitNonce` option. By default the sanitizer drops `<script>` and every
     `on*` handler, so sanitized rich text is script-free by construction.
   - When a caller opts into script retention, stamp the request nonce on the
     emitted `<script>` tags and reject any inline event handler, `style`
     breakout, or `javascript:`/`data:` URL.

3. **CSP violation reporting**
   - Add a `report-uri` / `report-to` endpoint on the backend or Next.js route
     (`/api/csp-report`) that ingests `SecurityPolicyViolationEvent` reports and
     logs nonce gaps with the blocked document URI and directive, so nonce
     regressions surface in production telemetry.

4. **Tests**
   - Property-based tests around `sanitizeHtml` asserting: no `on*` attributes,
     no `javascript:`/`vbscript:` URLs, no `style` breakout, and that every
     retained script carries the propagated nonce.
   - E2E Playwright test renders rich text under the enforced production CSP
     header and asserts zero CSP violations.

### Affected Files

- `frontend/src/components/SafeHtml.tsx`
- `frontend/src/components/providers/CspNonceProvider.tsx` (new)
- `frontend/src/lib/sanitize.ts`
- `frontend/src/app/layout.tsx`
- `frontend/next.config.ts` (CSP report endpoint configuration)
- `frontend/src/__tests__/lib/sanitize.test.ts`
- `frontend/e2e/rich-text-csp.spec.ts` (new)

### Acceptance Criteria

- Rich-text rendering works under the enforced strict CSP with no
  `'unsafe-inline'` exception for scripts.
- Sanitizer output is provably script-free unless a valid nonce is supplied.
- CSP violations are reported and observable in telemetry.
- E2E test passes with zero CSP violations.

---

## 2. #2395 — Multi-Tab Session Synchronization with Leader Election

### Problem

Every browser tab runs an independent session timer and refresh cycle in
`AuthProvider` (`frontend/src/components/providers/AuthProvider.tsx`). Expiry
in one tab does not sign out the others, and concurrent silent refreshes race
token rotation (one tab's refresh invalidates another's token family), causing
logout loops and phantom expiries.

### Design

1. **Cross-tab event channel**
   - Add `frontend/src/lib/auth/sessionSync.ts` implementing a typed
     `BroadcastChannel("soroban-session")` wrapper with a `storage` event
     fallback (`localStorage` key `soroban-session-event`) for browsers without
     `BroadcastChannel`.
   - Message types: `refresh`, `token-rotated`, `expired`, `logout`, `countdown`.

2. **Leader election with Web Locks API**
   - Elect a single leader tab using
     `navigator.locks.request("soroban-session-leader", { mode: "exclusive" }, ...)`.
   - Only the leader schedules silent refresh / rotation and publishes the
     resulting tokens and expiry over the channel.
   - If Web Locks is unavailable, fall back to a `localStorage` lease with a
     heartbeat timestamp and leader takeover on lease expiry.
   - Followers consume leader-published tokens and never call `manager.refresh()`
     directly.

3. **Shared timeout modal**
   - Broadcast the authoritative `expiresAt` and countdown state from the
     leader so all tabs display one coherent `SessionTimeoutModal` and a single
     shared countdown.
   - Expiry or logout in any tab broadcasts to every other tab, clearing the
     token and closing the modal.

4. **Tests**
   - Playwright multi-context tests simulating two tabs: leader election,
     concurrent silent refresh (single network refresh), expiry propagation,
     logout propagation, and leader failover when the leader tab closes.
   - Unit tests for the sync message reducer and fallback lease logic.

### Affected Files

- `frontend/src/lib/auth/sessionSync.ts` (new)
- `frontend/src/components/providers/AuthProvider.tsx`
- `frontend/src/components/SessionTimeoutModal.tsx`
- `frontend/src/lib/auth/session.ts`
- `frontend/e2e/multi-tab-session.spec.ts` (new)

### Acceptance Criteria

- Only one tab performs token refresh at a time; no refresh race or token-family
  invalidation occurs.
- Refresh, expiry, and logout propagate to all tabs.
- Timeout modal and countdown are synchronized across tabs.
- Leader failover works when the leader tab closes or crashes.
- Multi-context Playwright tests pass.

---

## 3. #2393 — Call-Graph Layout Web Worker with Transferable Graph Buffers

### Problem

Transaction call-graph layout (`computeDagreLikeLayout` in
`frontend/src/utils/transactionGraphLayout.ts`) previously ran synchronously on
the main thread. The layered layout with in-comparator `indexOf` barycenter
lookups grows quadratically on wide graphs and freezes interaction when
inspecting large transactions.

### Design

1. **Off-thread layout with transferable buffers**
   - Keep layout execution in
     `frontend/src/workers/transactionGraphLayout.worker.ts`, invoked from the
     `TransactionCallGraphCanvas` component.
   - Serialize graph inputs and outputs as typed arrays (e.g. `Float32Array`
     positions, `Uint32Array` edge/source/target indices) and transfer their
     `ArrayBuffer`s using the structured-clone transfer list:
     `worker.postMessage(payload, [positions.buffer, edges.buffer])`.
   - Transfer ownership back on completion to avoid copying large layouts.

2. **Barycenter optimization**
   - Build a `Map<string, number>` of position indices once per sweep instead of
     calling `layer.indexOf(...)` inside the comparator.
   - Compute barycenters in a pre-pass, then sort by cached keys, reducing the
     sweep from O(n²) to O(n log n).

3. **Progressive rendering**
   - As each depth layer settles, post partial position updates from the worker
     (`{ requestId, layer, positions }`) so the canvas renders top-down while
     the worker finishes the remaining layers.
   - Discard stale responses by `requestId`.

4. **Fallback**
   - When `Worker` is unavailable (SSR/test), fall back to the synchronous
     implementation with identical output.

5. **Benchmarks and tests**
   - Benchmark 500+ node graphs (wide and deep) asserting main-thread frame
     budget is preserved (no long task > 50 ms) and stale requests are ignored.
   - Unit tests verify parity between worker and synchronous layout output.

### Affected Files

- `frontend/src/utils/transactionGraphLayout.ts`
- `frontend/src/workers/transactionGraphLayout.worker.ts`
- `frontend/src/components/TransactionCallGraphCanvas.tsx`
- `frontend/src/__tests__/components/TransactionCallGraphCanvas.node.test.ts`
- `frontend/src/__tests__/utils/transactionGraphLayout.bench.test.ts` (new)

### Acceptance Criteria

- Layout runs off the main thread for browser clients.
- Positions/edges move via transferable `ArrayBuffer`s with no large copies.
- Barycenter sweeps use precomputed position maps.
- Partial layer layouts render progressively; final layout matches the
  synchronous baseline.
- 500+ node benchmark preserves the main-thread frame budget.

---

## 4. #2367 — RPC Load Balancer Ledger-Aware Sticky Routing and Health Scoring

### Problem

`SorobanRpcManager` (`backend/src/services/sorobanRpcManager.js`) round-robins
or latency-selects across endpoints without considering ledger height. A
lagging node behind the tip serves stale simulation results and sequence
numbers, causing intermittent `sequence mismatch` and stale-state errors that
retrying against the same node reproduces.

### Design

1. **Continuous health scoring**
   - Track per-endpoint: ledger lag (`referenceLedger - latestLedger`), latency
     percentiles (EMA + recent sample window for p50/p95), and rolling error
     rate.
   - Compute a composite score, e.g.
     `score = w_lag * lagPenalty + w_latency * p95Latency + w_error * errorRate`,
     and weight endpoint selection by score rather than pure round-robin.
   - Re-score continuously on each health poll and RPC completion.

2. **Ledger-aware sticky routing**
   - Track a required ledger freshness per multi-step flow
     (simulate → sign → submit) and pin the flow to a single endpoint by a
     correlation/flow key.
   - Reject or re-route endpoints whose `latestLedger` is below the required
     freshness; keep the sticky endpoint while it remains healthy and fresh.

3. **SLO eviction with hysteresis**
   - Evict endpoints exceeding `RPC_MAX_LEDGER_LAG` from rotation until they
     resync, using circuit states (`OPEN` → `HALF_OPEN` → `CLOSED`).
   - Add hysteresis (require the endpoint to be within lag for N consecutive
     health checks before re-admission) to prevent flapping.

4. **Tests**
   - Unit tests with lag injection proving selection avoids stale nodes and
     sticky flows stay pinned to a fresh endpoint.
   - Tests for score re-weighting, SLO eviction, and hysteresis re-admission.

### Affected Files

- `backend/src/services/sorobanRpcManager.js`
- `backend/src/services/rpc/` (scoring/sticky-routing helpers, if extracted)
- `backend/src/__tests__/services/sorobanRpcManager.test.js` (or existing test
  suite)

### Acceptance Criteria

- Endpoint selection accounts for ledger lag, latency percentiles, and error
  rates with continuous re-scoring.
- Multi-step flows remain pinned to an endpoint meeting ledger freshness.
- Lagging endpoints are evicted with hysteresis and re-admitted only after
  resync.
- Lag-injection tests demonstrate routing avoids stale nodes and eliminates the
  reproducible sequence-mismatch failures.

---

## Verification Checklist

- [ ] Frontend type-check, lint, and unit tests pass.
- [ ] Backend lint and unit tests pass.
- [ ] Playwright E2E suites for CSP and multi-tab session pass.
- [ ] Performance benchmark for 500+ node graph layout meets frame budget.
- [ ] Lag-injection tests confirm stale RPC nodes are avoided.

## References

- Issue #2398 — [FRONTEND-305] Dynamic HTML Injection CSP Nonce Propagation
- Issue #2395 — [FRONTEND-302] Multi-Tab Session Synchronization
- Issue #2393 — [FRONTEND-300] Call-Graph Layout Web Worker
- Issue #2367 — [BACKEND-281] RPC Load Balancer Ledger-Aware Sticky Routing
