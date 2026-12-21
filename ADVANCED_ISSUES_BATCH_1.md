# Advanced Issues Batch 1: Smart Contracts (#161 - #180)

## Issue #161: [CONTRACT] Soroban Client Try-Pattern Migration across 26 Failing Contracts

**Labels:** `contract, testing, soroban-sdk, production-critical, launch-gate`

### Description
26 contract crates fail compilation under `cargo check --tests` because test suites mistakenly invoke `.unwrap()` on methods returning primitives (`()`, `u64`, `Address`) or attempt to assert `Err` on `client.method(...)` instead of `client.try_method(...)`. In Soroban SDK 20+, `client.method(...)` returns the inner type directly and panics on contract error.

### Location
`contracts/erc-721/src/test.rs, contracts/token-gated-access/src/test.rs, contracts/twamm/src/lib.rs`:
```rust
// contracts/erc-721/src/test.rs:784
client.initialize(&admin).unwrap(); // E0599: no method named `unwrap` found for `()`
assert_eq!(client.mint(&attacker, ...), Err(Error::Unauthorized)); // E0277: cannot compare u64 with Result
```

### Impact
Completely prevents automated CI test verification, hides regressions in core protocol crates, and blocks deployment pipeline validation.

### Required Fix
- Audit all 26 contract test modules and replace `client.<method>(...).unwrap()` with `client.<method>(...)` for success paths.
- Replace `assert_eq!(client.<method>(...), Err(...))` with `assert_eq!(client.try_<method>(...), Err(Ok(...)))` for negative assertions.
- Standardize setup fixtures to initialize the test environment without leaking boxed structures.
- Add a mandatory pre-commit Cargo hook enforcing `cargo test --workspace` zero-warning zero-error status.

### Reference
Soroban SDK Documentation: Generated Contract Clients & Testing Guide (v21+).

---

## Issue #162: [CONTRACT] Automated Storage TTL Lifetime Management and Archival Bump Protocol

**Labels:** `contract, storage, soroban-sdk, production-critical`

### Description
Soroban state entries require explicit TTL (Time-To-Live) extensions. Critical user state in persistent storage (e.g. token balances, protocol parameters, orderbook records) is written without setting threshold-based TTL extensions via `extend_ttl` or `bump_persistent`, risking permanent data eviction in production ledgers.

### Location
`crates/common-ttl/src/lib.rs and contracts/*/src/storage.rs`:
```rust
// contracts/key-value-store/src/storage.rs
env.storage().persistent().set(&key, &value);
// Missing bump_persistent: data risks archival after default ledgers expire!
```

### Impact
Protocol state entries will expire after ledger dormancy, locking user funds and rendering smart contracts uncallable on mainnet.

### Required Fix
- Implement a unified `bump_ttl` helper in `crates/common-ttl` establishing uniform thresholds (e.g., minimum 500 ledgers, bump to 100,000 ledgers).
- Integrate proactive TTL bumping on all read/write paths across all persistent storage entries.
- Implement administrative emergency archival recovery entry points.
- Add property tests verifying TTL extension after 10,000 simulated ledger ticks.

### Reference
Stellar Soroban State Archival & Lifetime Management Specification (SEP-0041).

---

## Issue #163: [CONTRACT] Cross-Contract Reentrancy Guard using Transient Storage

**Labels:** `contract, security, defi, production-critical`

### Description
The current reentrancy guard relies on instance storage writes that persist across invocations and impose unneeded state bloat. Soroban's transient temporary storage (`temporary()`) or stack-based execution scope must be utilized to provide zero-overhead, multi-contract reentrancy safety.

### Location
`contracts/reentrancy-guard/src/lib.rs and crates/common-security/src/lib.rs`:
```rust
// contracts/reentrancy-guard/src/lib.rs
pub fn enter(env: &Env) {
  let status: bool = env.storage().instance().get(&ENTERED).unwrap_or(false);
  if status { panic!("Reentrant call detected"); }
  env.storage().instance().set(&ENTERED, &true);
}
```

### Impact
Exposes lending protocols, flash loan executors, and token splitters to read-only and cross-function reentrancy exploits.

### Required Fix
- Refactor reentrancy guard to leverage `env.storage().temporary()` with scoped entry and exit guards.
- Implement RAII-style guard struct in `common-security` with automatic drop cleanup.
- Ensure reentrancy protection is applied to all external asset transfers and callback-bearing entrypoints.

### Reference
Stellar Soroban State Archival & Lifetime Management Specification (SEP-0041).

---

## Issue #164: [CONTRACT] Precision Math Decimal Rounding Remediation & Dust Sweeper

**Labels:** `contract, payments, precision-math, production-critical`

### Description
In `contracts/payment_gateway/src/payment_splitter.rs`, integer division truncation during proportional share allocations (`total_received * share / total_shares`) leaves unwithdrawable dust tokens permanently stranded in the contract.

### Location
`contracts/payment_gateway/src/payment_splitter.rs`:
```rust
// payment_splitter.rs:147
let allocator = (total_received * share) / total_shares; // Truncation loss
```

### Impact
Dust tokens accumulate permanently in the contract, becoming unclaimable and reducing effective token supply for all beneficiaries.

### Required Fix
- Track unallocated fractional dust remainders in a dedicated reserve pool per token.
- Provide an administrative `sweep_dust(token, destination)` entrypoint callable only when all beneficiary shares have been fully settled.
- Redirect dust to protocol reserves or a designated charity wallet on sweep.
- Emit `DustSwept` event with amount and recipient for auditability.

### Reference
Issue SC-079 reference from Web3 Student Lab.

---

## Issue #165: [CONTRACT] Cross-Contract Authorization Atomic Swap Security

**Labels:** `contract, defi, atomic-swap, production-critical`

### Description
Atomic cross-contract swaps lack proper authorization validation, allowing a malicious caller to craft crafted payloads that exploit differing `require_auth` checks across contracts, resulting in funds being locked in an inconsistent state.

### Location
`contracts/atomic-swap/src/lib.rs and contracts/oracle/src/lib.rs`:
```rust
// atomic-swap.rs:validation gap
if sender == expected_sender { // Missing cross-check
    execute_swap();
}
```

### Impact
Attacker can manipulate swap conditions, resulting in partial fund transfers or complete lockout of swap reserves.

### Required Fix
- Implement cross-contract `require_auth` validation using Soroban's sender path auth.
- Add intermediate escrow contract with time-locked release conditions.
- Implement `swap_precondition` oracle verification before fund release.
- Add invariant checks: `balance_before + balance_after == total_reserves`.

### Reference
Soroban SDK Cross-Contract Authorization Guide (v22+).

---

## Issue #166: [CONTRACT] Bad Governor BRAIN Multi-Sig Quorum Manipulation

**Labels:** `contract, governance, security, production-critical`

### Description
The BRAIN multi-sig quorum calculation does not account for delegated voting weight changes between proposal creation and voting period, allowing a single entity to manipulate quorum by rapidly shifting delegate weights.

### Location
`contracts/governance/src/governance.rs`:
```rust
// governance.rs:quorum_gap
let quorum = total_weight * PERCENTAGE / 100; // Stale weight snapshot
```

### Impact
A single entity can force or block governance decisions by temporarily delegating weight, undermining DAO integrity.

### Required Fix
- Snap quorum calculation at proposal creation block height, not voting period end.
- Track delegate weight changes via `weight_change_proposals` and enforce delta limits.
- Require timelocked delegate changes: `set_delegate` takes effect after 30-day cooldown.
- Add on-chain governance attack detection and circuit breaker.

### Reference
Bravo DAO Governance Attack Vectors Analysis (2024).

---

## Issue #167: [CONTRACT] Decentralized Voting Period Manipulation Prevention

**Labels:** `contract, governance, security, production-critical`

### Description
Voting periods are determined by block height boundaries that can be manipulated by an attacker adjusting node configuration or tipping miners, shifting the voting window to favor specific outcomes.

### Location
`contracts/election/src/lib.rs`:
```rust
// election.rs:period_boundary
if ledger_height() > PROPOSAL_DEADLINE_HEIGHT { // Height manipulable }
    terminate_voting();
```

### Impact
Attacker extends or shortens voting period by manipulating network consensus, disenfranchising legitimate voters.

### Required Fix
- Anchor voting period start/end to `ledger_closed_at` timestamps, not heights.
- Require 2/3 quorum of validators to attest to period boundaries before they become active.
- Implement `adjust_voting_period` with 7-day timelock and super-majority governance approval.
- Emit `VotingPeriodAdjusted` event with old/new boundaries for transparency.

### Reference
Stellar Core Voting Period Integrity SEP-0036.

---

## Issue #168: [CONTRACT] Time-Lock Bypass via Timestamp Oracle Tampering

**Labels:** `contract, security, time-lock, production-critical`

### Description
Time-locked contracts use `ledger_timestamp()` for release conditions, but an attacker can manipulate the Soroban RPC timestamp via custom RPC endpoints, causing premature or delayed fund releases.

### Location
`contracts/time-lock/src/lib.rs`:
```rust
// time-lock.rs:release_condition
if ledger_timestamp() > RELEASE_TIME { // RPC-manipulable timestamp }
    release_funds();
```

### Impact
Attacker causes premature fund release (causing losses) or delayed release (causing liquidity crises).

### Required Fix
- Use `env.ledger().timestamp` from the authentic Soroban ledger, not RPC-supplied timestamp.
- Implement `verify_ledger_proof` using Soroban's native ledger proof verification.
- Add multi-oracle timestamp consensus: require 3/4 oracles to agree within 5% variance.
- Emit `TimestampOracleAligned` event with source timestamps for audit trail.

### Reference
Soroban Ledger Timestamp Integrity SEP-0048.

---

## Issue #169: [CONTRACT] Multi-Sig Threshold Escalation Attack Vectors

**Labels:** `contract, security, multi-sig, production-critical`

### Description
Multi-sig threshold can be escalated via a series of legitimate but rapid threshold-change transactions, gradually increasing from 2/3 to 3/4 without triggering admin alerts, then used to drain funds.

### Location
`contracts/multi-sig/src/lib.rs`:
```rust
// multi-sig.rs:threshold_change
if new_threshold <= old_threshold + 1 { // No rapid-change guard }
    update_threshold(new_threshold);
```

### Impact
Attacker increments threshold by 1% at a time across multiple transactions, eventually achieving unilateral control.

### Required Fix
- Enforce maximum threshold change rate: `new_threshold - old_threshold <= 1` per transaction.
- Require timelocked threshold changes: `set_threshold` takes effect after 48-hour cooldown.
- Emit `ThresholdChanged` event with old/new threshold and transaction hash for forensic analysis.
- Add on-chain monitoring: alert if threshold changes > 20% within 24 hours.

### Reference
Safe Guild Multi-Sig Attack Reports (2023-2024).

---

## Issue #170: [CONTRACT] Decentralized Exchange AMM Price Manipulation

**Labels:** `contract, defi,amm, production-critical`

### Description
AMM constant-product contracts suffer from price manipulation via sandwich attacks and flash loan-aided reserve draining, where an attacker temporarily drains one reserve, manipulates the price, and restores the reserve at a favorable rate.

### Location
`contracts/amm-constant-product/src/lib.rs`:
```rust
// amm.rs:swap_quote
let price = reserves.y / reserves.x; // No flash loan guard
```

### Impact
Attacker extracts value from all liquidity providers in a single swap, depleting reserves and causing cascading failures in dependent protocols.

### Required Fix
- Implement flash loan detection via `is_flash_loan` flag in swap calls.
- Require `min_amount_out` parameter in all swap quotes to prevent below-market fills.
- Implement balanced reserve ratio maintenance: rebalance when any reserve deviates > 15% from target.
- Add `anti-sandwich` ordering: bundle swaps with `payee` precedence via Soroban's order flow.

### Reference
AMM Price Manipulation Framework (Santiment, 2024).

---