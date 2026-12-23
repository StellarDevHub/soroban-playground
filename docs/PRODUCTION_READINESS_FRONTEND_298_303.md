# Production Readiness Solutions — FRONTEND-298 through FRONTEND-303

This document describes the implementation plan, design decisions, acceptance
criteria, and validation strategy for the open issues assigned to
`@danieloche635-bit`:

- **#2391 (FRONTEND-298)** — Granular error boundaries with per-panel recovery and state preservation
- **#2392 (FRONTEND-299)** — Soroban schema codegen: frontend validators generated from backend schemas
- **#2394 (FRONTEND-301)** — Virtualized repository file tree for 10k-file workspaces
- **#2396 (FRONTEND-303)** — WalletConnect mobile deep-link resume and session restoration

This is a documentation-only change; no application source files are modified
here. Each section defines the concrete work required to close the
corresponding issue.

---

## FRONTEND-298 — Granular Error Boundaries with Per-Panel Recovery and State Preservation

### Problem
A render error in one workspace panel (for example, a malformed contract event
payload) currently propagates to a single top-level boundary and unmounts the
entire workspace, including unsaved editor contents. Recovery requires a full
reload, which destroys user work.

### Implementation Plan
1. **Add a reusable `PanelErrorBoundary` component**
   - Create `frontend/src/components/errors/PanelErrorBoundary.tsx` implementing
     `getDerivedStateFromError` and `componentDidCatch`.
   - Accept `panelId`, `title`, `fallback`, `onRetry`, and `onError` props.
   - Render a targeted fallback card with the panel name, a human-readable
     error summary, a **Retry** action that resets boundary state, and a
     **Copy diagnostics** button.
2. **Wrap each workspace panel independently**
   - Editor panel, Events panel, Transaction Call Graph, XDR inspector, and
     deployment controls each get their own boundary in the workspace layout.
   - Keep sibling panels mounted; a crash in one panel must not unmount the
     others.
3. **Move editor document state to a store**
   - Persist open documents, dirty flags, cursor/selection, and undo history in
     the existing editor/workspace store outside the boundary subtree.
   - Rehydrate the editor from the store on remount after a panel retry.
   - Mirror the store to `sessionStorage` (debounced) to survive rare layout
     crashes.
4. **Diagnostics and telemetry**
   - Produce copyable diagnostics: panel ID, route/workspace ID, error name,
     message, component stack, and timestamp.
   - Emit a structured telemetry event (`panel_error_boundary`) through the
     existing telemetry hook, with opt-in redaction for contract source.
   - Report once per error and avoid retry loops by capping automatic retries.

### Affected Files
- `frontend/src/components/errors/PanelErrorBoundary.tsx` (new)
- `frontend/src/components/errors/PanelFallback.tsx` (new)
- `frontend/src/components/WorkspaceLayout.tsx`
- `frontend/src/components/TransactionCallGraph.tsx`
- `frontend/src/state/editorStore.ts`
- `frontend/src/lib/telemetry/*`

### Acceptance Criteria
- Fault-injected errors in any single panel are caught by that panel's boundary.
- Sibling panels remain interactive after a crash.
- Unsaved editor text is preserved and restored after retrying the editor panel.
- Fallback surfaces a retry action and copyable diagnostics.
- Telemetry records panel ID and error metadata without leaking contract source.

### Validation
- Add tests that force each panel to throw during render and assert sibling
  panels and editor document state survive.
- Verify retry resets the failed boundary and restores the panel.
- Verify the diagnostics payload is copyable and contains no redacted content.

---

## FRONTEND-299 — Soroban Schema Codegen: Frontend Validators Generated from Backend Schemas

### Problem
Frontend forms hand-write validation that duplicates the backend
Soroban/Zod schemas. Drift only appears at submission time as opaque on-chain
errors after the user has completed a form.

### Implementation Plan
1. **Define a canonical schema package**
   - Export shared Zod schemas for contract invocation parameters and other
     public request payloads from a single backend module consumed by codegen.
   - Add stable identifiers and field-level error message keys to each schema.
2. **Add a codegen script**
   - Create `scripts/generate-frontend-schemas.mjs` that reads the canonical
     schemas, converts them to JSON Schema, and emits TypeScript validators and
     form field metadata into `frontend/src/lib/generated/schemas/`.
   - Emit field configs (label, type, required, bounds, enum options, mapped
     error messages) alongside validators.
   - Include a deterministic header and sorted output for reproducible diffs.
3. **Wire validators into frontend forms**
   - Replace hand-written form validators with generated validators.
   - Map validation issues to field-level messages using the shared error key
     dictionary so frontend and backend surfaces are verbatim-identical.
4. **Enforce drift detection in CI**
   - Add a `codegen:check` script that regenerates to a temp directory and
     fails if output differs from committed files.
   - Run `codegen:check` in the frontend lint/test CI job.

### Affected Files
- `backend/src/schemas/*` (canonical schemas)
- `scripts/generate-frontend-schemas.mjs` (new)
- `frontend/src/lib/generated/schemas/*` (generated)
- `frontend/src/lib/stellar/validation.ts`
- `frontend/package.json` / root `package.json` scripts
- `.github/workflows/*` (drift check)

### Acceptance Criteria
- Generated validators are derived solely from backend schemas; no duplicated
  hand-written rules remain in migrated forms.
- CI fails when committed generated files differ from freshly generated output.
- Field-level error messages match backend responses for the same input.
- Shared fixture corpus produces identical pass/fail outcomes on frontend and
  backend.

### Validation
- Add cross-tier fixture tests that run one corpus through both backend Zod
  validation and frontend generated validators and assert identical results and
  error messages.
- Run `codegen:check` and confirm a clean tree after regeneration.
- Test representative Soroban input types: addresses, symbols, integers,
  vectors, optionals, and enums.

---

## FRONTEND-301 — Virtualized Repository File Tree for 10k-File Workspaces

### Problem
The file tree mounts one DOM node per entry. A 10,000-file workspace causes
thousands of nodes, high memory use, and scroll jank. Expansion state is
unbounded and directories are fetched eagerly.

### Implementation Plan
1. **Flatten the visible tree model**
   - Build a memoized list of visible nodes from the tree data plus expanded
     directory IDs.
   - Use a virtualization library (for example `@tanstack/react-virtual`) to
     render only rows in the viewport with overscan.
2. **Preserve scroll position**
   - Keep the expanded-ID set in the workspace store.
   - Capture and restore scroll offset across expand/collapse and file events,
     accounting for anchor row changes so the viewport does not jump.
3. **Lazy directory loading**
   - Fetch directory children only on first expansion; cache responses keyed by
     directory path.
   - Invalidate affected cache entries and refresh expanded directories on file
     create/delete/rename events.
   - Show inline loading and error states in the directory row.
4. **Fuzzy quick-open for large workspaces**
   - Promote the existing fuzzy quick-open into the primary navigation surface
     when the tree exceeds a threshold.
   - Index file paths lazily and share the loaded cache with the tree.
5. **Large-tree guardrails**
   - Cap indentation/row height for predictable virtualization.
   - Avoid re-rendering all rows on selection or single-file changes.

### Affected Files
- `frontend/src/components/FileTree/*` (virtualized tree, row components)
- `frontend/src/state/workspaceStore.ts`
- `frontend/src/lib/filesystem/*` (lazy listing/cache)
- `frontend/src/components/QuickOpen/*`
- `frontend/src/components/TransactionCallGraph.tsx` (apply shared panel
  boundary/virtualization conventions)

### Acceptance Criteria
- A 10,000-file workspace mounts only the visible row window plus overscan.
- Mount time and scroll frame times meet the agreed benchmark budget on a
  generated 10k-file fixture.
- Expanding a collapsed directory triggers a single lazy fetch and uses cached
  data on subsequent expansions.
- File events invalidate cached listings and update expanded directories.
- Scroll position is preserved across expand/collapse and selection changes.

### Validation
- Add a generated 10k-file fixture benchmark measuring mount time, DOM node
  count, and scroll performance.
- Add unit tests for flattening, expansion state, lazy fetch caching,
  invalidation, and scroll preservation.
- Verify fuzzy quick-open opens files correctly in both small and large trees.

---

## FRONTEND-303 — WalletConnect Mobile Deep-Link Resume and Session Restoration

### Problem
On mobile, WalletConnect session and pairing state lives in memory. When the
wallet app handles a request and deep-links back, the dApp often loses the
in-flight session and forces the user to restart pairing and signing.

### Implementation Plan
1. **Persist session state through redirects**
   - Store the pending pairing/session snapshot in `sessionStorage` before
     initiating mobile redirects, including expiry and wallet metadata.
   - On boot/resume, restore only non-stale sessions; validate expiry and clear
     stale entries to avoid silent mismatches.
   - Keep tab-scoped state and clean it up after completion or cancellation.
2. **Validate deep-link return URLs**
   - Implement a strict allow-list validator for return URLs and deep-link
     parameters (scheme, host/path, session topic, request ID).
   - Reject or safely ignore malformed/unknown return targets rather than
     redirecting blindly.
   - Preserve resume intent (pending sign request ID, session topic, chain ID)
     and replay interrupted sign requests exactly once after restoration.
3. **Handle missing wallet apps**
   - Detect platform (iOS/Android/desktop) and offer store deep-links when no
     wallet handler is available instead of a dead-end error.
   - Include fallback copy to copy the connection URI or retry with another
     wallet.
4. **Lifecycle hardening**
   - Deduplicate resume handling across visibility change / page show events.
   - Emit clear state transitions (idle, pairing, awaiting_return, resuming,
     connected, error) for the UI.

### Affected Files
- `frontend/src/lib/wallets/WalletConnectAdapter.ts`
- `frontend/src/state/walletStore.ts`
- `frontend/src/lib/wallets/deepLink.ts` (new validator/resume helper)
- Mobile wallet UI components handling pairing/signing

### Acceptance Criteria
- A redirected sign flow restores the session and completes without
  re-pairing.
- Expired session snapshots are discarded gracefully with actionable UI state.
- Invalid return URLs and mismatched request IDs are rejected.
- Missing wallet apps produce store links rather than dead-end errors.
- Resume replay fires at most once per pending request.

### Validation
- Add simulated wallet-app switch flows in mobile emulation (Playwright device
  profiles) covering successful return, stale session, invalid return URL, and
  absent wallet app.
- Unit-test expiry handling, return-url validation, intent replay, and
  deduplication.
- Confirm signing succeeds after a simulated background/foreground cycle.

---

## Cross-Cutting Validation
- `pnpm lint` / `pnpm typecheck` (or repository equivalents) pass.
- Unit tests and Playwright suites for the affected panels and mobile flows
  pass.
- Codegen drift check and 10k-file benchmark run in CI.
- No unrelated source changes are included in the implementation PRs.
