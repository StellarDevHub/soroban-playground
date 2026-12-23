# Production Readiness — FRONTEND-306 to FRONTEND-309

This document describes the implementation plan, design decisions, and validation
strategy for the four frontend production-readiness issues assigned to
`sandrawillow001-afk`:

| Issue | Ticket | Summary |
| --- | --- | --- |
| #2399 | FRONTEND-306 | RPC ledger divergence indicator and automatic endpoint failover UX |
| #2400 | FRONTEND-307 | Template registry versioned content hashing and cache-busting fetches |
| #2401 | FRONTEND-308 | Monaco view-state persistence quota management and LRU eviction |
| #2402 | FRONTEND-309 | Long-task attribution telemetry for playground operations (RUM) |

---

## FRONTEND-306 — RPC Ledger Divergence Indicator & Automatic Failover (#2399)

### Problem
When the selected Soroban RPC endpoint lags the network tip, the UI silently
renders stale ledgers, balances, and simulation results. Users debug phantom
state issues that are actually endpoint lag.

### Solution
- **Endpoint health tracking** (`frontend/src/lib/stellar/rpcHealth.ts`)
  - Poll `getLatestLedger` across configured RPC endpoints on an interval.
  - Record each endpoint's latest ledger height, latency, and consecutive
    failure count.
  - Compute `tipHeight = max(healthy endpoints)` and mark endpoints as
    divergent when `tipHeight - endpointHeight > LEDGER_LAG_THRESHOLD`.
- **Divergence badges**
  - Surface a per-endpoint badge in the network/endpoint selector whenever an
    endpoint is behind tip beyond the threshold, with the lag amount and the
    observed tip height.
- **Automatic read-path failover with write stickiness**
  - Read calls (`getAccount`, `getContractData`, simulation, etc.) route to the
    freshest healthy endpoint.
  - Write flows stay pinned to the endpoint chosen at submission start so
    transaction footprints remain consistent; pinning is cleared after the
    transaction is submitted or fails definitively.
- **Freshness annotations**
  - Expose an `as of ledger N` label on data views backed by a lagging or
    pinned ledger snapshot.
- **Tests**
  - Lag-injection tests with mocked endpoints at divergent heights asserting
    that reads fail over to the freshest endpoint, writes remain sticky, and
    divergence badges render.
  - Threshold boundary tests and all-endpoints-stale fallback behavior.

### Acceptance Criteria
- [ ] Divergence badges appear when an endpoint is behind tip beyond threshold.
- [ ] Read paths automatically fail over to the freshest healthy endpoint.
- [ ] Write flows remain sticky to their initial endpoint.
- [ ] Data views display `as of ledger N` freshness labels.
- [ ] Lag-injection tests cover failover, stickiness, and badge rendering.

---

## FRONTEND-307 — Template Registry Versioned Content Hashing & Cache-Busting Fetches (#2400)

### Problem
Template metadata and contents are fetched by mutable slug without content
versioning. Template updates mid-session can mix old metadata with new file
contents, and HTTP caches can serve inconsistent generations. There is no
integrity hash tying a rendered template to the bytes reviewed.

### Solution
- **Content-addressed templates** (`frontend/src/services/templateService.ts`)
  - Compute SHA-256 content hashes for template manifests and each file.
  - Fetch manifests by hash and file contents from hash-addressed URLs.
  - Add cache-busting query params / immutable cache headers keyed by hash so
    HTTP caches can never serve a mismatched generation.
- **Generation pinning**
  - Pin an opened template to the manifest generation/hash at open time.
  - Keep metadata and file fetches generation-consistent for the lifetime of the
    editing session.
  - When a generation bump is detected, prompt the user to refresh instead of
    silently swapping contents.
- **Client-side integrity verification**
  - Recompute each file's SHA-256 in the browser and verify it against the
    manifest before instantiating the template into the editor.
  - Refuse to load mismatched content and surface an explicit integrity error.
- **Tests**
  - Mid-session update simulation tests asserting generation pinning holds and
    refresh prompts appear on generation bumps.
  - Hash-mismatch tests asserting tampered content is rejected.

### Acceptance Criteria
- [ ] Templates are versioned and fetched by content hash.
- [ ] Opened templates stay pinned to a manifest generation.
- [ ] Generation bumps prompt a refresh rather than mixing generations.
- [ ] Client-side hash verification blocks mismatched content.
- [ ] Mid-session update tests confirm generation pinning.

---

## FRONTEND-308 — Monaco View-State Persistence Quota Management & LRU Eviction (#2401)

### Problem
Editor view states (cursor, scroll, folds per file) persist to `localStorage`
forever. Heavy users accumulate hundreds of entries until writes fail silently
and view restoration degrades unpredictably, with no eviction bounds.

### Solution
- **Bounded store with LRU eviction** (`frontend/src/lib/monacoViewState.ts`)
  - Track `lastAccessedAt` per file entry and enforce a maximum entry count and
    total byte budget well under the browser quota.
  - Evict least-recently-used entries when either bound is exceeded.
  - Account for per-entry serialized size and handle `QuotaExceededError`
    explicitly (evict, retry once, then surface a recoverable warning instead of
    failing silently).
- **Compressed, versioned serialization**
  - Version the storage schema (`schemaVersion`) with migration handling.
  - Use compact/delta-friendly encoding for folds and view state to reduce
    footprint.
- **Settings controls**
  - Expose storage usage (entry count and bytes) plus a clear-all control in
    settings.
- **Tests**
  - Quota-pressure tests simulating hundreds of files, asserting eviction keeps
    the store within bounds, recently used entries survive, and corrupt/old
    schemas migrate or reset safely.

### Acceptance Criteria
- [ ] View-state store enforces entry-count and byte-size bounds with LRU eviction.
- [ ] Serialized state is compressed and schema-versioned with migration support.
- [ ] Quota failures are handled explicitly and never fail silently.
- [ ] Settings show storage usage and provide a clear control.
- [ ] Quota-pressure tests cover hundreds of files.

---

## FRONTEND-309 — Long-Task Attribution Telemetry for Playground Operations (RUM) (#2402)

### Problem
Main-thread long tasks (>50ms) during compile/deploy/graph operations are
invisible in production. Without `PerformanceObserver` attribution there is no
way to tell whether jank comes from layout, linting, rendering, or third-party
scripts, and performance regressions ship undetected.

### Solution
- **Long-task instrumentation** (`frontend/src/lib/stellar/rum.ts`)
  - Use `PerformanceObserver` with the `longtask` entry type.
  - Tag observed long tasks with the active operation context
    (`compile`, `layout`, `lint`, `render`, `deploy`, `graph`).
  - Sample entries under privacy constraints (no user content, only duration,
    operation tag, and coarse device/memory class).
- **Aggregation & budgets**
  - Aggregate p75/p95 task durations per operation and report to telemetry
    dashboards with regression alerts against per-operation performance budgets.
- **Device/memory correlation**
  - Attach coarse device/memory class to each sample to prioritize low-end
    user experience.
- **Consent gating**
  - Gate all RUM telemetry behind the existing consent/privacy controls; no
    observer setup or reporting occurs when consent is absent.
- **Tests**
  - Unit tests with mocked `PerformanceObserver` entries verifying operation
    tagging, percentile aggregation, consent gating, and graceful behavior in
    browsers without `longtask` support.

### Acceptance Criteria
- [ ] Long tasks are instrumented and tagged by operation.
- [ ] p75/p95 durations are aggregated per operation with budget alerts.
- [ ] Samples include coarse device/memory class.
- [ ] Telemetry is fully gated behind existing consent controls.
- [ ] Tests cover tagging, aggregation, consent gating, and unsupported browsers.

---

## Cross-Cutting Verification
- TypeScript type-check passes.
- Existing frontend unit tests continue to pass.
- New unit tests for all four issues pass in CI.
- No user-identifying data is collected by RUM telemetry.

Closes #2399
Closes #2400
Closes #2401
Closes #2402
