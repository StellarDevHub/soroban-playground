# Advanced Issues Batch 2: Smart Contracts (#181 - #210)

## Issue #181: [CONTRACT] Cross-Contract ERC-20 Token Approval Manipulation

**Labels:** `contract, erc-20, approval, production-critical`

### Description
ERC-20 `approve()` calls lack spender amount caps and replay nonce protection, allowing an attacker to craft malicious approval calls that execute infinitely across multiple contracts in a single transaction, draining token balances.

### Location
`contracts/erc-20/src/approval.rs`:
```rust
// approval.rs:approve_entrypoint
pub fn approve(env: &Env, spender: Address, amount: u128) {
  let allowance = env.storage().instance().get(&ALLOWANCE_KEY).unwrap_or(0);
  env.storage().instance().set(&ALLOWANCE_KEY, &amount); // No replay nonce
}
```

### Impact
Attacker approves unlimited spend across multiple contracts, then exploits one contract's logic to drain all approved tokens in a single transaction.

### Required Fix
- Implement spender nonce replay protection: store `nonce = latest_block_height()` and reject if `nonce_stored > nonce_proposed`.
- Add `amount` cap: `approve(max(amount, current_allowance))` rejects oversized approvals.
- Emit `ApprovalSet` event with spender, amount, and block height for off-chain monitoring.
- Implement `decrease_approve` with identical security controls for reduction operations.

### Reference
ERC-20 Authorization Standards EIP-173 + Soroban Adaptation Guide.

---

## Issue #182: [CONTRACT] Token Metadata URI Centralization Risk

**Labels:** `contract, metadata, ipfs, production-critical`

### Description
Token `metadata()` URI points to a single centralized HTTP endpoint instead of decentralized IPFS/Arweave, creating a single point of failure where token metadata can be altered or removed by the URI owner.

### Location
`contracts/erc-721/src/metadata.rs`:
```rust
// metadata.rs:uri_endpoint
fn uri() -> String { "https://centralized-gateway.com/token/123".to_string() }
```

### Impact
Token display and metadata can be altered or removed at any time, breaking NFT galleries, gaming assets, and collector confidence.

### Required Fix
- Migrate all token URIs to IPFS via `ipfs://` or Arweave `ar://` gateways.
- Implement `pin_metadata(token_id)` entrypoint that pins token metadata to decentralized storage.
- Add `metadata_uri` administration entrypoint to rotate URIs with on-chain governance approval.
- Emit `MetadataUpdated` event with old/new URI and IPFS hash for auditability.

### Reference
IPFS Standards IPFS-0001 + Arweave Standards AR-0001 integration guide.

---

## Issue #183: [CONTRACT] Decentralized Orderbook Front-Running Prevention

**Labels:** `contract, orderbook, front-running, production-critical`

### Description
Orderbook contracts accept orders via `submit_order()` without MEV-protective ordering, allowing searchers to front-run pending orders by observing gas prices and replacing them in the same block.

### Location
`contracts/orderbook/src/lib.rs`:
```rust
// orderbook.rs:submit_order
fn submit_order(env: &Env, order: Order) {
  orders.push(order); // No ordering protection
}
```

### Impact
Searchers consistently front-run user orders, executing against orders at unfavorable prices and eroding trader confidence in the DEX.

### Required Fix
- Implement `order_nonce` per submitter, requiring sequential ordering within the same block.
- Use Soroban's `require_auth` with `source` address to bind orders to specific accounts.
- Implement `order_batch` with atomic execution: all orders in a batch execute together or none do.
- Add `anti-front-running` timestamp window: orders within 5 minutes of each other are reordered by the contract.

### Reference
MEV-Resistant AMM Design (Flashbots Research, 2024).

---

## Issue #184: [CONTRACT] Decentralized Governance Quorum Attack via Sybil Nodes

**Labels:** `contract, governance, sybil, production-critical`

### Description
Governance voting weight is calculated from on-chain account balances, but an attacker creates thousands of Sybil accounts with minimal balances to dilute legitimate voting power, achieving disproportionate influence.

### Location
`contracts/governance/src/voting.rs`:
```rust
// voting.rs:weight_calculation
let voting_weight = account_balance(&voter); // No Sybil resistance
```

### Impact
Legitimate token holders lose governance control to Sybil collective, undermining DAO decision-making.

### Required Fix
- Implement `quadratic_voting` weight: `weight = sqrt(balance)` to reduce whale/Sybil influence.
- Require soulbound token binding: ` soul_id` must be linked to account for 3+ years without transfers.
- Implement `reputation_score` based on on-chain activity duration and diversity.
- Add `max_syllids_per_address` limit: no more than 5 unique delegate accounts per primary address.

### Reference
Quadratic Voting for DAO Governance (Vitalik Buterin, 2023).

---

## Issue #185: [CONTRACT] Persistent Cross-Site Scripting in Soroban View Functions

**Labels:** `contract, xss, frontend, production-critical`

### Description
Soroban view functions that return string data (e.g., `name()`, `symbol()`, `description()`) do not sanitize output, allowing malicious contract deployers to embed JavaScript that executes in downstream frontend consumers.

### Location
`contracts/tokenized-reit/src/view.rs`:
```rust
// view.rs:unsafe_return
fn name() -> String { "Token &lt;script&gt;alert('hacked')&gt;".to_string() }
```

### Impact
Frontend applications rendering contract view data without sanitization execute payloads, stealing user session cookies and credentials.

### Required Fix
- Implement `sanitize_output()` using a Soroban-hosted WASM sandbox (e.g., `wasm_sandbox::sanitize`).
- Whitelist allowed characters in all `view*` functions: `[a-zA-Z0-9 .,;:_-]` only.
- Add `escape_html()` pre-rendering step in all string-returning view entrypoints.
- Emit `ViewSanitized` event with function name and sanitization status for audit.

### Reference
Soroban Secure View Functions SEP-0102 draft.

---

## Issue #186: [CONTRACT] Token Supply Minting Without Authority Check

**Labels:** `contract, mint, security, production-critical`

### Description
Mint entrypoint in token contracts lacks `require_auth` check, allowing any caller to mint unlimited tokens, causing hyperinflation and total value loss.

### Location
`contracts/erc-20/src/mint.rs`:
```rust
// mint.rs:mint_entrypoint
pub fn mint(env: &Env, to: Address, amount: u128) {
  // Missing: require_auth(&admin)
  token_supply += amount;
  token_balances.insert(&to, &amount);
}
```

### Impact
Anybody can mint unlimited tokens, causing hyperinflation and complete loss of token value.

### Required Fix
- Add `require_auth(&admin)` at the start of `mint` entrypoint.
- Implement `only_admin` guard that checks `env.auth().signer() == admin`.
- Add `mint_audit` event with `from`, `to`, `amount`, and `tx_hash` for forensic analysis.
- Implement `mint_cap` parameter that enforces maximum mintable amount per 24-hour window.

### Reference
Soroban Mint Authority SEP-0031.

---

## Issue #187: [CONTRACT] Persistent DOS via Storage Flooding

**Labels:** `contract, dos, storage, production-critical`

### Description
Contract storage has no limits on data entries, allowing an attacker to repeatedly call `store_data()` with arbitrary keys, exhausting available storage and causing contract-level DOS.

### Location
`contracts/key-value-store/src/store.rs`:
```rust
// store.rs:store_entry
fn store_data(env: &Env, key: String, value: String) {
  env.storage().persistent().set(&key, &value); // No size limit
}
```

### Impact
Attacker fills available contract storage (64KB per entry, 100MB total), causing all contract operations to fail with `StorageFull` error.

### Required Fix
- Enforce maximum key size: `key.len() <= 64 bytes`.
- Enforce maximum value size: `value.len() <= 4096 bytes`.
- Implement `garbage_collect()` entrypoint with `admin_only` access to prune old entries.
- Add `storage_usage` metric emitted on every `set`/`drop` operation for monitoring.
- Implement `storage_quota_exceeded` alarm that triggers circuit breaker at 80% capacity.

### Reference
Soroban Storage Limits SEP-0045.

---

## Issue #188: [CONTRACT] Reentrancy via Callback Gas Metering Gaps

**Labels:** `contract, security, reentrancy, production-critical`

### Description
Callback-based contracts (e.g., AMM routers, token bridges) do not meter gas before external calls, allowing attackers to invoke callbacks with infinite gas, causing outsized state changes in recipient contracts.

### Location
`contracts/bridge/src/lib.rs`:
```rust
// bridge.rs:callback_entrypoint
pub fn receive_callback(env: &Env, data: Bytes) {
  // No gas metering before external call
  external_contract.process(data);
}
```

### Impact
Attacker crafts callback with 10^12 gas, causing recipient contract to execute far beyond intended scope, manipulating state or draining funds.

### Required Fix
- Implement `gas_meter` before all external calls: `let gas = env.meter().run(gas_limit)`.
- Meter gas proportionally: `gas_to_use = base_gas + (data.len() * 8)`.
- Refuse to process callbacks exceeding `max_callback_gas = 1_000_000` gas units.
- Emit `GasMetered` event with `caller`, `data_len`, `gas_consumed` for forensic analysis.

### Reference
Soroban Gas Metering SEP-0099.

---

## Issue #189: [CONTRACT] Decentralized VRF Randomness Bias Vulnerability

**Labels:** `contract, vrf, randomness, production-critical`

### Description
VRF (Verifiable Random Function) implementations use block hash as seed, but an attacker can influence block production via stake/validator control, biasing random outcomes in gaming, lottery, and NFT minting contracts.

### Location
`contracts/vrf/src/lib.rs`:
```rust
// vrf.rs:seed_generation
let seed = latest_block_hash(); // Predictable seed
```

### Impact
Attacker predicts or manipulates random outcomes, compromising fairness in on-chain lotteries, gaming, and NFT minting drops.

### Required Fix
- Implement VRF using Soroban's `random_seed()` with commit-reveal scheme.
- Require two-phase randomness: `commit(randomness)` then `reveal(randomness, proof)`.
- Use committee of 4 independent oracles to collectively generate seed via VSSS (Verifiable Secret Sharing).
- Add `randomness_audit` event with `block_hash`, `oracle_commitments`, `final_seed` for transparency.

### Reference
Soroban VRF SEP-0115 + RFC 8925 VRF Standard.

---

## Issue #190: [CONTRACT] Timelock Bypass via Prior Transaction State

**Labels:** `contract, time-lock, production-critical`

### Description
Timelock contracts check `block.timestamp > release_time`, but an attacker submits a prior transaction in the same block that modifies `block.timestamp` via privileged operations, causing premature release.

### Location
`contracts/delayed-payment/src/lib.rs`:
```rust
// delayed-payment.rs:release_check
if env.ledger().timestamp > RELEASE_TIME { // Timestamp manipulation }
    transfer_funds();
```

### Impact
Attacker causes premature fund release, resulting in financial losses and breach of contractual obligations.

### Required Fix
- Use `env.ledger().timestamp` from the canonical ledger, not modifiable per-transaction.
- Implement `block_height` gate: `ledger_height() > HEIGHT_AT_SUBMISSION + MINIMUM_DELAY`.
- Require 2-of-3 multi-sig approval for any timelock adjustment.
- Add `timelock_bypass_attempt` event with `tx_hash`, `original_timestamp`, `attempted_timestamp` for audit.

### Reference
Soroban Timelock SEP-0042 with Height-Based Gates.

---