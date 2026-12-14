#!/usr/bin/env python3
"""
Final Production Gate: 150 Master Issues Generator for Soroban Playground
Generates 50 Smart Contract, 50 Backend, and 50 Frontend Production Issues.
Writes to FINAL_PRODUCTION_150_ISSUES.md and data/final_production_150_issues.json
"""

import json
import os
import sys

def get_contract_issues():
    return [
        {
            "id": 161,
            "category": "CONTRACT",
            "title": "Soroban Client Test Harness Migration to Try-Pattern across 26 Failing Contracts",
            "labels": ["contract", "testing", "soroban-sdk", "production-critical", "launch-gate"],
            "location": "contracts/erc-721/src/test.rs, contracts/token-gated-access/src/test.rs, contracts/twamm/src/lib.rs",
            "code": """// contracts/erc-721/src/test.rs:784
client.initialize(&admin).unwrap(); // E0599: no method named `unwrap` found for `()`
assert_eq!(client.mint(&attacker, ...), Err(Error::Unauthorized)); // E0277: cannot compare u64 with Result""",
            "description": "26 contract crates fail compilation under `cargo check --tests` because test suites mistakenly invoke `.unwrap()` on methods returning primitives (`()`, `u64`, `Address`) or attempt to assert `Err` on `client.method(...)` instead of `client.try_method(...)`. In Soroban SDK 20+, `client.method(...)` returns the inner type directly and panics on contract error.",
            "impact": "Completely prevents automated CI test verification, hides regressions in core protocol crates, and blocks deployment pipeline validation.",
            "fix": [
                "Audit all 26 contract test modules and replace `client.<method>(...).unwrap()` with `client.<method>(...)` for success paths.",
                "Replace `assert_eq!(client.<method>(...), Err(...))` with `assert_eq!(client.try_<method>(...), Err(Ok(...)))` for negative assertions.",
                "Standardize setup fixtures to initialize the test environment without leaking boxed structures.",
                "Add a mandatory pre-commit Cargo hook enforcing `cargo test --workspace` zero-warning zero-error status."
            ],
            "reference": "Soroban SDK Documentation: Generated Contract Clients & Testing Guide (v21+)."
        },
        {
            "id": 162,
            "category": "CONTRACT",
            "title": "Automated Storage TTL Lifetime Management and Archival Bump Protocol",
            "labels": ["contract", "storage", "soroban-sdk", "production-critical"],
            "location": "crates/common-ttl/src/lib.rs and contracts/*/src/storage.rs",
            "code": """// contracts/key-value-store/src/storage.rs
env.storage().persistent().set(&key, &value);
// Missing bump_persistent: data risks archival after default ledgers expire!""",
            "description": "Soroban state entries require explicit TTL (Time-To-Live) extensions. Critical user state in persistent storage (e.g. token balances, protocol parameters, orderbook records) is written without setting threshold-based TTL extensions via `extend_ttl` or `bump_persistent`, risking permanent data eviction in production ledgers.",
            "impact": "Protocol state entries will expire after ledger dormancy, locking user funds and rendering smart contracts uncallable on mainnet.",
            "fix": [
                "Implement a unified `bump_ttl` helper in `crates/common-ttl` establishing uniform thresholds (e.g., minimum 500 ledgers, bump to 100,000 ledgers).",
                "Integrate proactive TTL bumping on all read/write paths across all persistent storage entries.",
                "Implement administrative emergency archival recovery entry points.",
                "Add property tests verifying TTL extension after 10,000 simulated ledger ticks."
            ],
            "reference": "Stellar Soroban State Archival & Lifetime Management Specification (SEP-0041)."
        },
        {
            "id": 163,
            "category": "CONTRACT",
            "title": "Cross-Contract Reentrancy Guard using Transient Storage",
            "labels": ["contract", "security", "defi", "production-critical"],
            "location": "contracts/reentrancy-guard/src/lib.rs and crates/common-security/src/lib.rs",
            "code": """// contracts/reentrancy-guard/src/lib.rs
pub fn enter(env: &Env) {
  let status: bool = env.storage().instance().get(&ENTERED).unwrap_or(false);
  if status { panic!(\"Reentrant call detected\"); }
  env.storage().instance().set(&ENTERED, &true);
}""",
            "description": "The current reentrancy guard relies on instance storage writes that persist across invocations and impose unneeded state bloat. Soroban's transient temporary storage (`temporary()`) or stack-based execution scope must be utilized to provide zero-overhead, multi-contract reentrancy safety.",
            "impact": "Exposes lending protocols, flash loan executors, and token splitters to read-only and cross-function reentrancy exploits.",
            "fix": [
                "Refactor reentrancy guard to leverage `env.storage().temporary()` with scoped entry and exit guards.",
                "Implement RAII-style guard struct in `common-security` with automatic drop cleanup.",
                "Ensure reentrancy protection is applied to all external asset transfers and callback-bearing entrypoints.",
                "Write adversarial fuzz tests simulating recursive callbacks across mock token contracts."
            ],
            "reference": "Soroban Security Standards: Transient Storage and Reentrancy Protection Patterns."
        },
        {
            "id": 164,
            "category": "CONTRACT",
            "title": "Strict Authorization Context with require_auth_for_args Enforcement",
            "labels": ["contract", "security", "authorization", "production-critical"],
            "location": "contracts/access-control/src/lib.rs and contracts/admin-setter/src/lib.rs",
            "code": """// contracts/admin-setter/src/lib.rs
pub fn set_admin(env: Env, new_admin: Address) {
  let admin: Address = get_admin(&env);
  admin.require_auth(); // Broad authorization without argument binding!
}""",
            "description": "Several contracts invoke generic `address.require_auth()` without parameter bindings. In Soroban, unconstrained authorizations permit transaction fee sponsor hijacking or call reordering. Critical operations must enforce `require_auth_for_args` with specific method payloads.",
            "impact": "Allows malicious relayers or frontrunners to execute authorized payloads against unintended arguments or altered execution parameters.",
            "fix": [
                "Audit all contracts and replace ambiguous `require_auth()` calls with explicit `require_auth_for_args(&env, args)`.",
                "Implement strict role-based access control (RBAC) in `crates/common-security`.",
                "Verify signature delegation mechanics when contracts are invoked via account abstraction wallets.",
                "Add test coverage verifying that altering any parameter causes immediate authorization failure."
            ],
            "reference": "Stellar Soroban Authorization Framework Documentation."
        },
        {
            "id": 165,
            "category": "CONTRACT",
            "title": "Arbitrary Precision Fixed-Point Math Engine with Rounding Direction Specification",
            "labels": ["contract", "math", "defi", "production-critical"],
            "location": "crates/common-math/src/lib.rs",
            "code": """// crates/common-math/src/lib.rs
pub fn mul_div(a: u128, b: u128, denominator: u128) -> u128 {
  // Truncates toward zero without configurable rounding or 256-bit intermediate overflow protection
  (a * b) / denominator
}""",
            "description": "DeFi contracts (AMM, lending, interest rate models, yield vaults) perform arithmetic using primitive `u128` operations susceptible to intermediate overflow and truncation bias. Protocols require explicit rounding direction control (round up for debt, round down for claims) backed by 256-bit intermediate registers.",
            "impact": "Protocols suffer cumulative rounding bleed, arbitrage drain from rounding-to-zero bugs, or transaction reversions due to unexpected intermediate multiplication overflow.",
            "fix": [
                "Implement `U256` intermediate arithmetic in `crates/common-math` with zero runtime allocations.",
                "Add explicit rounding modes: `Rounding::Up`, `Rounding::Down`, and `Rounding::Nearest`.",
                "Expose checked and saturating arithmetic functions returning contract-friendly typed error codes.",
                "Run proptest suites verifying mathematical equivalence against standard financial models."
            ],
            "reference": "OpenZeppelin Contracts / Uniswap v3 FullMath Specification."
        },
        {
            "id": 166,
            "category": "CONTRACT",
            "title": "Flash Loan Pool Reserve Invariant and Fee Accrual Verification",
            "labels": ["contract", "defi", "flash-loan", "production-critical"],
            "location": "contracts/flash-loan/src/lib.rs",
            "code": """// contracts/flash-loan/src/lib.rs
// Post-execution pool check only validates current balance >= previous balance
let balance_after = get_balance(&env, &token);
if balance_after < balance_before + fee { panic!(\"Flash loan repayment insufficient\"); }""",
            "description": "Flash loan pool implementation compares simple balances before and after callback execution without accounting for re-entered borrows, fee split distribution, or token fee-on-transfer variations. Malicious borrowers can manipulate internal accounting or siphon protocol fees.",
            "impact": "Risk of flash loan drain, liquidity provider insolvency, or uncollateralized extraction of protocol reserves.",
            "fix": [
                "Implement strict balance checkpointing tracking principal and accrued fee shares separately.",
                "Enforce strict reentrancy locking preventing nested flash loans within the same execution frame.",
                "Verify actual token balance via Stellar Asset Contract interface before and after the loan callback.",
                "Add integration tests covering multi-token arbitrage and failed repayment reverts."
            ],
            "reference": "EIP-3156: Flash Loans Specification & Soroban Implementation Patterns."
        },
        {
            "id": 167,
            "category": "CONTRACT",
            "title": "Multi-Signature Wallet Threshold Invariant and Deadlock Guard",
            "labels": ["contract", "multisig", "security", "production-critical"],
            "location": "contracts/multisig-wallet/src/lib.rs",
            "code": """// contracts/multisig-wallet/src/lib.rs
pub fn set_threshold(env: Env, threshold: u32) {
  // Allows threshold > total signers, permanently freezing wallet assets!
  env.storage().instance().set(&THRESHOLD, &threshold);
}""",
            "description": "The multi-signature wallet allows setting a threshold that exceeds the active signer count, or modifying signers without adjusting the threshold. Furthermore, signature collation does not enforce strictly increasing lexicographical signer addresses, risking signature replay.",
            "impact": "Irreversible multisig deadlock, permanent loss of treasury assets, and vulnerable signature aggregation.",
            "fix": [
                "Enforce invariant: `1 <= threshold <= signers.len()` at every mutation entrypoint.",
                "Require sorted, unique signer arrays to prevent duplicate signatures from passing quorum checks.",
                "Implement a time-delayed recovery signer mechanism for disaster recovery.",
                "Add invariant tests verifying that no combination of operations can freeze the treasury."
            ],
            "reference": "Gnosis Safe Multi-Sig Formal Verification Principles."
        },
        {
            "id": 168,
            "category": "CONTRACT",
            "title": "Time-Locked Escrow Dispute Arbitration Quorum and Expiration Clawback",
            "labels": ["contract", "escrow", "security", "production-critical"],
            "location": "contracts/escrow/src/lib.rs",
            "code": """// contracts/escrow/src/lib.rs
pub fn resolve_dispute(env: Env, arbiter: Address, winner: Address) {
  // Single arbiter can unilaterally redirect escrow funds without multi-sig quorum or dispute window
}""",
            "description": "Escrow contracts rely on a single arbiter address without multi-signature dispute resolution or timeouts. If the arbiter's key is compromised or inactive, escrowed funds remain frozen indefinitely with no fallback clawback mechanism.",
            "impact": "Custodial deadlock for trade participants and single-point-of-failure vulnerabilities in high-value settlements.",
            "fix": [
                "Implement multi-arbiter $M$-of-$N$ threshold voting for dispute resolutions.",
                "Add automated timeout expiration allowing buyers/sellers to claim refunds after SLA expiration.",
                "Support partial milestone settlements and pro-rata escrow splits.",
                "Write contract tests covering arbiter stall and timeout recovery sequences."
            ],
            "reference": "Stellar Smart Contract Escrow Architecture Patterns."
        },
        {
            "id": 169,
            "category": "CONTRACT",
            "title": "Constant Product AMM K-Invariant Floor and Rounding Direction Guarantees",
            "labels": ["contract", "defi", "amm", "production-critical"],
            "location": "contracts/amm-constant-product/src/lib.rs and contracts/amm-pool/src/lib.rs",
            "code": """// contracts/amm-constant-product/src/lib.rs
let new_k = (reserve_a - out_a) * (reserve_b + in_b);
if new_k < k { panic!(\"K invariant violated\"); }""",
            "description": "Constant product AMM evaluates the $k = x \\cdot y$ invariant without subtracting swap fees before the product check or verifying minimum liquidity lock on initial pool creation. This leaves pools open to zero-liquidity division-by-zero crashes and first-depositor inflation attacks.",
            "impact": "Vulnerability to sandwich attacks, first-depositor share manipulation, and gradual reserve drainage through rounding truncation.",
            "fix": [
                "Lock `MINIMUM_LIQUIDITY` (1,000 shares burned to dead address) on initial pool provisioning.",
                "Enforce rounding up on output tokens and rounding down on pool share minting.",
                "Implement dynamic fee deduction prior to invariant verification.",
                "Add property tests verifying $k$ is monotonically non-decreasing over 100,000 random swaps."
            ],
            "reference": "Uniswap v2 Core Technical Whitepaper / Soroban DeFi Library."
        },
        {
            "id": 170,
            "category": "CONTRACT",
            "title": "Concentrated Liquidity Tick Math Bitwise Alignment and Range Transition Safety",
            "labels": ["contract", "defi", "amm", "production-critical"],
            "location": "contracts/concentrated-liquidity/src/tick_math.rs",
            "code": """// contracts/concentrated-liquidity/src/tick_math.rs
// Bitwise tick traversal contains unused functions and unbounded iteration loops:
pub fn get_tick_at_sqrt_ratio_round_up(sqrt_ratio_x96: u128) -> Result<i32, Error>""",
            "description": "Concentrated liquidity implementation contains unreferenced tick calculation routines, unbounded tick bitmap iterations, and lacks protection against zero-liquidity price slippage jumps when traversing uninitialized tick ranges.",
            "impact": "Exceeding contract CPU budget during multi-tick crossing, causing swap transactions to abort and blocking liquidity updates.",
            "fix": [
                "Implement bitmap word indexing with fast bit-scan intrinsics (CTZ/CLZ) for sub-ledger tick lookups.",
                "Enforce maximum tick traversal limits per swap to prevent instruction budget exhaustion.",
                "Reconcile unused functions in `tick_math.rs` and verify parity with standard Q64.96 fixed-point math.",
                "Add proptests verifying exact price and tick conversions across the full $i32$ tick bounds."
            ],
            "reference": "Uniswap v3 Math Invariant Specification."
        },
        {
            "id": 171,
            "category": "CONTRACT",
            "title": "Decentralized Identity Credential Revocation Accumulator with Cryptographic Nonces",
            "labels": ["contract", "identity", "did", "production-critical"],
            "location": "contracts/did-registry/src/lib.rs and contracts/identity-registry/src/lib.rs",
            "code": """// contracts/did-registry/src/lib.rs
// Revocation relies on deleting instance storage keys, which fails to prove revocation non-membership
pub fn revoke_credential(env: Env, cred_id: u32) {
  env.storage().persistent().remove(&DataKey::Credential(cred_id));
}""",
            "description": "DID identity registry lacks an efficient cryptographic revocation accumulator. Removing keys from persistent storage does not provide verifiable non-revocation proofs for off-chain verifiers and leaves issuers unable to rotate schemas without invalidating active credentials.",
            "impact": "Compromised credentials cannot be provably verified as revoked in off-chain zero-knowledge or verifier workflows.",
            "fix": [
                "Implement a dynamic cryptographic accumulator or Merkle revocation tree on-chain.",
                "Support credential schema versioning and status list bitmaps.",
                "Restore and expand schema verification test cases in `contracts/did-registry/src/test.rs`.",
                "Benchmark storage and CPU footprint for batch credential issuance and revocation."
            ],
            "reference": "W3C Verifiable Credentials Status List 2021 & Soroban Cryptography Primitives."
        },
        {
            "id": 172,
            "category": "CONTRACT",
            "title": "Dynamic NFT Metadata On-Chain SVG Compression and Attribute Determinism",
            "labels": ["contract", "nft", "storage", "production-critical"],
            "location": "contracts/dynamic-nft/src/lib.rs",
            "code": """// contracts/dynamic-nft/src/lib.rs
// Raw uncompressed SVG strings stored in instance storage exceed contract bytecode and memory limits
pub fn render_svg(env: Env, token_id: u64) -> String""",
            "description": "Dynamic NFT contract stores verbose SVG tags directly in persistent contract storage, quickly exceeding Soroban's per-entry storage size limits (64KB) and consuming excessive gas during on-chain rendering.",
            "impact": "Minting and evolving dynamic NFTs fails with storage quota exhaustion on public networks.",
            "fix": [
                "Decompose SVG rendering into modular template components stored in shared contract instances.",
                "Store only raw numeric attributes on-chain and reconstruct SVG dynamically using byte buffers.",
                "Implement strict boundary checks preventing attribute overflow during gameplay or evolution.",
                "Add tests asserting render gas consumption remains under 20% of the Soroban transaction budget."
            ],
            "reference": "EIP-721 On-Chain Metadata Standards & Soroban Memory Architecture."
        },
        {
            "id": 173,
            "category": "CONTRACT",
            "title": "Yield Optimizer Vault Compounding Slippage and Sandwich Attack Mitigation",
            "labels": ["contract", "defi", "yield", "production-critical"],
            "location": "contracts/yield-optimizer/src/lib.rs",
            "code": """// contracts/yield-optimizer/src/lib.rs
// Harvest routine executes swaps on underlying DEX without minimum received checks
pub fn harvest(env: Env) {
  let reward_amount = claim_rewards(&env);
  router.swap_exact_tokens_for_tokens(&reward_amount, &0, ...); // Slippage tolerance is 0%!
}""",
            "description": "Yield optimizer vault's automated reinvestment (`harvest`) executes market swaps without minimum received parameters (`amount_out_min`) or twap oracle verification, making compounding transactions prime targets for MEV sandwich bots.",
            "impact": "Protocol yield is drained by frontrunning sandwich bots during every compounding cycle, degrading user APY to negative returns.",
            "fix": [
                "Integrate TWAP oracle price bounds into all harvest and reinvestment swap routes.",
                "Enforce configurable maximum slippage (e.g. 50 basis points) on all decentralized exchange swaps.",
                "Restrict harvest calls to authenticated keeper bots with fee reimbursement caps.",
                "Add fuzz tests simulating aggressive price deviations during compounding invocations."
            ],
            "reference": "Yearn Vault v2 Architecture Principles / Soroban DeFi Hardening."
        },
        {
            "id": 174,
            "category": "CONTRACT",
            "title": "Algorithmic Stablecoin Protocol Bad Debt Socialization and Liquidation Auction Engine",
            "labels": ["contract", "defi", "stablecoin", "production-critical"],
            "location": "contracts/stablecoin/src/lib.rs and contracts/stablecoin/src/flash_mint.rs",
            "code": """// contracts/stablecoin/src/lib.rs
// Single-phase liquidation without auction mechanism:
if position.collateral_ratio < liquidation_ratio {
  liquidator.take_collateral_at_discount();
}""",
            "description": "The stablecoin contract enforces instant collateral liquidation at a fixed discount rate. During market crashes, fixed-discount liquidations leave underwater positions unliquidated, producing protocol bad debt with no reserve backstop or stability pool socialization mechanism.",
            "impact": "Unbacked stablecoin de-pegging and rapid protocol insolvency during severe collateral price drawdowns.",
            "fix": [
                "Implement Dutch auction liquidation engine with decaying collateral price discovery.",
                "Create a dedicated Stability Pool where depositors absorb liquidations in exchange for discounted collateral.",
                "Add bad debt socialization and protocol reserve deficit recovery mechanics.",
                "Stress-test protocol under 50% simulated flash crashes with delayed oracle updates."
            ],
            "reference": "MakerDAO Multi-Collateral Dai Liquidation 2.0 Specifications."
        },
        {
            "id": 175,
            "category": "CONTRACT",
            "title": "Elimination of no_std Box Allocator Leak in Key-Value Store",
            "labels": ["contract", "rust", "memory", "production-critical"],
            "location": "contracts/key-value-store/src/lib.rs",
            "code": """// contracts/key-value-store/src/lib.rs:119
let env = Box::leak(Box::new(env)); // E0433: cannot find type `Box` in this scope""",
            "description": "The key-value-store contract test harness invokes `Box::leak` in `#![no_std]` without the `alloc` crate, crashing compilation and establishing an anti-pattern for heap allocations in Soroban smart contracts.",
            "impact": "Contract fails compilation and leaks host memory during environment setup.",
            "fix": [
                "Refactor test setup to pass references `&Env` without heap allocation.",
                "Eliminate all manual heap manipulation across `#![no_std]` contract crates.",
                "Ensure strict zero-allocation primitives in contract core hot paths.",
                "Verify `cargo check -p key-value-store --tests` passes with zero compiler warnings."
            ],
            "reference": "The Embedded Rust Book: `#![no_std]` without Allocation."
        },
        {
            "id": 176,
            "category": "CONTRACT",
            "title": "Standardized Contract Event Topics and Emission Schema Specification",
            "labels": ["contract", "events", "indexing", "production-critical"],
            "location": "contracts/*/src/lib.rs",
            "code": """// contracts/crop-insurance/src/lib.rs
env.events().publish((symbol_short!(\"payout\"),), (policy_id, amount));
// Topic schema lacks indexed actor addresses and uniform event envelopes!""",
            "description": "Event publication across contracts uses ad-hoc tuple signatures without standardized topics (Action, Primary Identity, Secondary Identity). Indexers and RPC consumers are unable to establish generic event subscriptions or build audit trails.",
            "impact": "Frontend dashboards and backend indexers fail to filter events accurately, leading to dropped notifications and broken transaction feeds.",
            "fix": [
                "Define a canonical `ContractEvent` envelope in `crates/soroban-shared-modules`.",
                "Standardize topics to `(Symbol::new(&env, \"EventName\"), Actor: Address, Id: u64)` across all contracts.",
                "Include monotonic sequence counters and timestamps in event payloads.",
                "Add unit tests validating topic structure and payload serialization for every contract event."
            ],
            "reference": "Soroban Event Ingestion Standard (SEP-0038)."
        },
        {
            "id": 177,
            "category": "CONTRACT",
            "title": "TWAMM Piecewise-Linear Virtual Order Settlement Arithmetic Hardening",
            "labels": ["contract", "defi", "twamm", "production-critical"],
            "location": "contracts/twamm/src/lib.rs",
            "code": """// contracts/twamm/src/lib.rs:860
// Unchecked arithmetic on block intervals:
let rate = order.amount / (order.end_block - order.start_block);""",
            "description": "The Time-Weighted Average Market Maker contract executes virtual order splitting over block intervals without checking for division by zero when `end_block == start_block`, and lacks overflow guards on accumulated execution rates.",
            "impact": "Traders can submit zero-length orders that trigger immediate contract panics or overflow cumulative pool balance trackers.",
            "fix": [
                "Enforce minimum order duration (e.g., minimum 10 ledgers) on order placement.",
                "Use fixed-point scaled math for virtual order execution rates.",
                "Resolve all 48 compiler errors in `contracts/twamm/src/lib.rs` test module.",
                "Add integration tests verifying multi-order convergence to market spot prices."
            ],
            "reference": "Paradigm TWAMM Research Paper & Formal Mathematical Proofs."
        },
        {
            "id": 178,
            "category": "CONTRACT",
            "title": "Limit Orderbook Crossing Engine with Strict Price-Time Priority",
            "labels": ["contract", "defi", "orderbook", "production-critical"],
            "location": "contracts/limit-order-book/src/lib.rs",
            "code": """// contracts/limit-order-book/src/lib.rs
// Order matching traverses unindexed lists without sorted red-black tree or radix index
pub fn match_orders(env: Env, order_id: u64)""",
            "description": "The limit order book matches orders by linear iteration across unsorted persistent storage entries, violating price-time priority guarantees and quickly hitting Soroban CPU instruction budget limits.",
            "impact": "Large orderbooks become unmatchable on-chain due to gas exhaustion; orders can be matched out-of-order by frontrunning miners.",
            "fix": [
                "Implement bucketed price-level queues with linked-list order indices.",
                "Enforce strict price-time priority at matching time.",
                "Cap maximum matched fills per transaction to guarantee execution within gas limits.",
                "Write benchmarks verifying sub-100k instruction footprint per matched trade."
            ],
            "reference": "DeFi High-Frequency Order Matching Algorithms."
        },
        {
            "id": 179,
            "category": "CONTRACT",
            "title": "Carbon Credit Token Retirement Verification with Non-Fungible Batch Serial Proofs",
            "labels": ["contract", "rwa", "carbon-credits", "production-critical"],
            "location": "contracts/carbon-credits/src/lib.rs and contracts/carbon-credit/src/lib.rs",
            "code": """// contracts/carbon-credits/src/lib.rs
pub fn retire(env: Env, from: Address, amount: i128) {
  // Burns fungible balance without recording project registry IDs or serial certificate hashes
}""",
            "description": "Retiring carbon credit tokens only decrements the user's fungible balance. It does not record the registry serial numbers (e.g. Verra, Gold Standard) or create a non-transferable certificate of retirement.",
            "impact": "Double-counting of environmental offsets, non-compliance with carbon accounting standards, and lack of verifiability.",
            "fix": [
                "Implement a non-transferable on-chain `RetirementCertificate` event and storage record.",
                "Bind retired amounts to specific registry project IDs and vintage serial ranges.",
                "Enforce authority signatures from verified registry validation oracles.",
                "Add automated verification tests asserting certificate uniqueness."
            ],
            "reference": "IETA (International Emissions Trading Association) Carbon Tokenization Standards."
        },
        {
            "id": 180,
            "category": "CONTRACT",
            "title": "Parametric Weather Oracle Outlier Trimming and Multi-Source Consensus",
            "labels": ["contract", "oracle", "insurance", "production-critical"],
            "location": "contracts/weather-oracle/src/lib.rs and contracts/weather-data-oracle/src/lib.rs",
            "code": """// contracts/weather-oracle/src/lib.rs
pub fn report_weather(env: Env, reporter: Address, station_id: u32, rainfall_mm: u32) {
  // Accepts reports from single reporters without multi-station consensus or IQR outlier filtering
}""",
            "description": "Parametric weather oracle accepts individual data points from whitelisted addresses without checking for cross-station consensus, historical variance bounds, or trimmed median calculations.",
            "impact": "Faulty or malicious sensor readings can trigger catastrophic false payouts in parametric insurance contracts.",
            "fix": [
                "Implement multi-oracle consensus requiring at least $K$ of $N$ reports per measurement epoch.",
                "Apply Interquartile Range (IQR) outlier trimming before updating benchmark metrics.",
                "Enforce minimum reporting frequency and maximum allowable timestamp staleness.",
                "Add simulation tests for corrupted data feeds and network partition events."
            ],
            "reference": "Decentralized Oracle Networks for Parametric Insurance Whitepaper."
        },
        {
            "id": 181,
            "category": "CONTRACT",
            "title": "Parametric Crop Insurance Actuarial Reserve Ratio Enforcement",
            "labels": ["contract", "insurance", "actuarial", "production-critical"],
            "location": "contracts/crop-insurance/src/lib.rs",
            "code": """// contracts/crop-insurance/src/lib.rs
pub fn underwrite_policy(env: Env, farmer: Address, coverage: i128, premium: i128) {
  // Underwrites new policies without checking aggregate protocol solvency or reserve ratios!
}""",
            "description": "The crop insurance contract underwrites policies without verifying that total active coverage liabilities are backed by the underwriting pool's liquid reserves, risking complete default during regional weather disasters.",
            "impact": "Underwriting pool insolvency where approved insurance claims cannot be paid to policyholders.",
            "fix": [
                "Implement global capital adequacy check: `TotalLiquidReserves >= TotalActiveCoverage * MinimumReserveFactor`.",
                "Enforce geographic risk correlation caps to prevent overexposure in a single climate zone.",
                "Implement premium lockups and reinsurance treaty hooks.",
                "Write stress tests simulating concurrent 100% loss claims across all active policies."
            ],
            "reference": "NAIC (National Association of Insurance Commissioners) Solvency Models."
        },
        {
            "id": 182,
            "category": "CONTRACT",
            "title": "Cross-Chain Bridge Inbound Message Proof Verification and Replay Nonces",
            "labels": ["contract", "bridge", "security", "production-critical"],
            "location": "contracts/cross-chain-bridge/src/lib.rs and contracts/ccip-bridge/src/lib.rs",
            "code": """// contracts/cross-chain-bridge/src/lib.rs
pub fn receive_message(env: Env, source_chain: u32, payload: Bytes, signatures: Vec<BytesN<64>>) {
  // Lacks monotonic nonce tracking; identical payload and signatures can be replayed!
}""",
            "description": "The cross-chain bridge receives messages from foreign chains without tracking unique message UUIDs or per-chain monotonic sequence numbers, exposing the bridge to replay attacks.",
            "impact": "Attackers can replay valid cross-chain unlock messages to drain bridge reserves repeatedly.",
            "fix": [
                "Implement a bitmap and mapping of executed message hashes and monotonic sequence nonces.",
                "Verify validator multisig quorum against an on-chain validator set with epoch tracking.",
                "Introduce rate-limiting caps on total hourly bridge withdrawal volumes.",
                "Write comprehensive test cases attempting message replay with modified nonces."
            ],
            "reference": "Chainlink CCIP Architecture & Cross-Chain Security Standards."
        },
        {
            "id": 183,
            "category": "CONTRACT",
            "title": "Governance DAO Proposal Execution Quorum Floor and Timelock Cancellation Gates",
            "labels": ["contract", "governance", "dao", "production-critical"],
            "location": "contracts/governance/src/lib.rs and contracts/dao-treasury/src/lib.rs",
            "code": """// contracts/governance/src/lib.rs
pub fn execute_proposal(env: Env, proposal_id: u64) {
  // Executes immediately upon voting conclusion without a mandatory timelock delay!
}""",
            "description": "The governance contract allows passing and executing proposals without an execution timelock delay or emergency guardian veto window. Malicious flash-loan proposals can pass and drain the treasury within a single block.",
            "impact": "Vulnerability to governance takeovers, flash-loan voting attacks, and sudden treasury drainage.",
            "fix": [
                "Enforce a minimum 48-hour timelock between proposal voting closure and execution.",
                "Implement emergency guardian veto capability during the timelock window.",
                "Use historical checkpointed voting balances (snapshots) to prevent flash-loan voting.",
                "Test emergency cancellation workflows and vote weight delegation edge cases."
            ],
            "reference": "Compound Governance v2 / OpenZeppelin TimelockController."
        },
        {
            "id": 184,
            "category": "CONTRACT",
            "title": "Options Vault Black-Scholes Delta Approximation and Collateralization Safety",
            "labels": ["contract", "derivatives", "options", "production-critical"],
            "location": "contracts/options/src/lib.rs and contracts/options-vault/src/lib.rs",
            "code": """// contracts/options-vault/src/lib.rs
// Strike price calculation does not verify underlying asset volatility or expiration timestamps
pub fn mint_option(env: Env, strike_price: i128, expiry: u64)""",
            "description": "Options contracts allow writers to mint uncollateralized options or settle contracts after expiration using outdated spot prices instead of an immutable settlement price locked at expiration timestamp.",
            "impact": "Option writers can default on obligations, or buyers can exercise expired out-of-the-money options due to price latency.",
            "fix": [
                "Require 100% full collateralization in escrow for all minted call and put options.",
                "Implement an oracle checkpoint mechanism that records the exact settlement price at expiration.",
                "Prevent exercising after the expiration deadline has elapsed.",
                "Add invariant tests ensuring collateral cannot be withdrawn before option settlement."
            ],
            "reference": "Deribit Exchange Settlement Rules & Options Financial Engineering."
        },
        {
            "id": 185,
            "category": "CONTRACT",
            "title": "Tokenized REIT Dividend Distribution Engine with Dust Retention and Fractional Accrual",
            "labels": ["contract", "rwa", "reit", "production-critical"],
            "location": "contracts/tokenized-reit/src/lib.rs and contracts/reit/src/lib.rs",
            "code": """// contracts/tokenized-reit/src/lib.rs
// Divides rental yield by token total supply directly:
let payout_per_share = rental_income / total_shares; // Truncation drops thousands in dividend dust!""",
            "description": "Tokenized Real Estate Investment Trust calculates rental distributions using raw integer division without scaling factors, losing significant dividend yields as truncation dust over hundreds of distribution cycles.",
            "impact": "Persistent cumulative loss of rental income for fractional property shareholders.",
            "fix": [
                "Implement dividend-per-share accumulator with $10^{18}$ scaling factor.",
                "Store undistributed fractional remainder in a dedicated contract dust reserve.",
                "Support gas-efficient dividend claiming via lazy evaluation upon transfer/withdrawal.",
                "Write tests verifying zero lost tokens over 10,000 distributions with prime share distributions."
            ],
            "reference": "ERC-4626 Tokenized Vault Standard / Stellar Asset Tokenization."
        },
        {
            "id": 186,
            "category": "CONTRACT",
            "title": "Quadratic Voting Cost Calculation and Sybil-Resistant Identity Verification",
            "labels": ["contract", "governance", "quadratic-voting", "production-critical"],
            "location": "contracts/quadratic-voting/src/lib.rs",
            "code": """// contracts/quadratic-voting/src/lib.rs
pub fn vote(env: Env, voter: Address, proposal_id: u32, votes: u32) {
  let cost = votes * votes; // Unchecked arithmetic can overflow u32
}""",
            "description": "Quadratic voting implementation computes vote cost ($V^2$) using primitive integers without overflow checks and lacks verification of verified human identity, leaving the system open to Sybil attacks that split votes across multiple accounts.",
            "impact": "Wealthy participants can split funds across dozens of sock-puppet addresses to achieve sub-linear voting discounts, undermining democratic governance.",
            "fix": [
                "Integrate with DID identity registry to enforce proof-of-unique-human identity.",
                "Implement checked 64-bit quadratic math preventing integer overflow.",
                "Verify voter token balance locks for the duration of the election.",
                "Add tests proving that splitting votes across multiple identities yields no cost advantage."
            ],
            "reference": "Gitcoin Quadratic Funding & Glen Weyl / Vitalik Buterin Research Papers."
        },
        {
            "id": 187,
            "category": "CONTRACT",
            "title": "Bug Bounty Smart Contract Payout Escrow with Time-Decaying Claim Verification",
            "labels": ["contract", "security", "bug-bounty", "production-critical"],
            "location": "contracts/bug-bounty/src/lib.rs",
            "code": """// contracts/bug-bounty/src/lib.rs
// Status updates allow admin to unilaterally cancel bounties while valid submissions are in review
pub fn cancel_bounty(env: Env, bounty_id: u64)""",
            "description": "Bug bounty smart contract permits project sponsors to cancel bounties immediately and withdraw escrowed rewards even when active vulnerability reports are awaiting triage, creating a moral hazard.",
            "impact": "White-hat security researchers risk having vulnerability discoveries stolen without receiving guaranteed escrowed payouts.",
            "fix": [
                "Implement a 30-day notice timelock for bounty cancellations with active submission locks.",
                "Support third-party security triager arbitration for disputed vulnerability severity ratings.",
                "Store encrypted vulnerability hashes on-chain as immutable proof-of-prior-art.",
                "Add tests verifying that submitted vulnerabilities lock corresponding escrow tiers."
            ],
            "reference": "Immunefi Smart Contract Bug Bounty Standards."
        },
        {
            "id": 188,
            "category": "CONTRACT",
            "title": "Marketplace Auction Cartel Collusion and Bidder Ring Defense",
            "labels": ["contract", "auctions", "game-theory", "production-critical"],
            "location": "contracts/cartel/src/lib.rs and contracts/dutch-auction/src/lib.rs",
            "code": """// contracts/dutch-auction/src/lib.rs
// Bidding does not require commitment deposit, allowing griefing bid cancellations
pub fn place_bid(env: Env, bidder: Address, price: i128)""",
            "description": "Auctions lack commit-reveal bidding or non-refundable bid deposits, allowing colluding bidder rings to artificially suppress clearing prices or spoof bids to manipulate fair market value.",
            "impact": "Sellers receive below-market clearing prices due to coordinated bidder ring manipulation.",
            "fix": [
                "Implement commit-reveal sealed-bid auction scheme with hashed bid commitments.",
                "Require lockup of collateral deposits returned only after auction settlement.",
                "Implement anti-sniping dynamic auction extension when bids arrive in closing minutes.",
                "Add formal property tests evaluating bidder ring equilibria."
            ],
            "reference": "Vickrey-Clarke-Groves Auction Mechanisms & On-Chain Game Theory."
        },
        {
            "id": 189,
            "category": "CONTRACT",
            "title": "Content Publishing Deep Royalty Splitter with Circular Dependency Protection",
            "labels": ["contract", "nft", "royalties", "production-critical"],
            "location": "contracts/content-publishing/src/lib.rs and contracts/royalty-splitter/src/lib.rs",
            "code": """// contracts/royalty-splitter/src/lib.rs
pub fn distribute(env: Env, amount: i128) {
  // Recursively calls child contracts without call-depth limit or cycle detection!
}""",
            "description": "Content publishing and royalty splitting contracts support cascading multi-tier splits across collaborating creators. If contracts contain mutual or circular references, distribution triggers infinite recursion and panics.",
            "impact": "Permanent lockup of marketplace sale revenues within unresolvable royalty contracts.",
            "fix": [
                "Enforce maximum call depth (e.g., maximum 3 tiers) on nested splits.",
                "Implement cycle detection using visited address sets.",
                "Use pull-over-push dividend distribution where creators claim their own accrued shares.",
                "Add tests demonstrating graceful execution when processing deeply nested 10-party splits."
            ],
            "reference": "EIP-2981 NFT Royalty Standard & Soroban Call Depth Boundaries."
        },
        {
            "id": 190,
            "category": "CONTRACT",
            "title": "Subscription Stream Payment Engine Pro-Rata Cancellation Clawback",
            "labels": ["contract", "payments", "streaming", "production-critical"],
            "location": "contracts/subscription-stream/src/lib.rs",
            "code": """// contracts/subscription-stream/src/lib.rs
// Linear interpolation does not account for ledger timestamp jumps:
let elapsed = env.ledger().timestamp() - stream.start_time;""",
            "description": "Continuous payment streaming contract calculates streaming balances without guarding against integer division inaccuracies or timestamp manipulation across ledger boundaries, leading to discrepancies during cancellations.",
            "impact": "Subscribers or merchants can exploit edge-of-second timestamps to overdraw streaming balances upon cancellation.",
            "fix": [
                "Calculate streaming balances using exact fixed-point rate-per-second multipliers.",
                "Implement automatic debiting buffers protecting merchant receivables.",
                "Enforce atomic clawback of unstreamed principal to subscriber upon termination.",
                "Add test suite verifying continuous streams across 1,000,000 simulated seconds."
            ],
            "reference": "Sablier / Superfluid Continuous Payment Streaming Standards."
        },
        {
            "id": 191,
            "category": "CONTRACT",
            "title": "Gas Sponsor Tank Quota Rate Limiting and Sponsor Drainage Prevention",
            "labels": ["contract", "gas", "account-abstraction", "production-critical"],
            "location": "contracts/gas-sponsor-tank/src/lib.rs",
            "code": """// contracts/gas-sponsor-tank/src/lib.rs
pub fn sponsor_transaction(env: Env, user: Address, max_fee: i128) {
  // Lacks per-user rate limits; a single user can drain the entire sponsor tank in a tight loop!
}""",
            "description": "Gas sponsor tank allows application operators to subsidize transaction fees for end users. The contract currently lacks per-user hourly and daily quota budgets, allowing malicious actors to drain the sponsor pool.",
            "impact": "Exhaustion of application fee sponsorship reserves, stranding legitimate users with unexecutable transactions.",
            "fix": [
                "Implement token bucket rate limiting per user address and contract target.",
                "Enforce daily sponsorship caps and global circuit breakers when reserves fall below 10%.",
                "Require signature attestations from backend relayer before sponsoring fees.",
                "Add rate limit exhaustion tests confirming transaction rejections once user quotas fill."
            ],
            "reference": "EIP-4337 Paymaster Architecture & Gas Tank Tokenomics."
        },
        {
            "id": 192,
            "category": "CONTRACT",
            "title": "Analysis Utils Wasm Bytecode Inspection and Instruction Budget Estimator",
            "labels": ["contract", "tooling", "wasm", "production-critical"],
            "location": "contracts/analysis-utils/src/lib.rs",
            "code": """// contracts/analysis-utils/src/lib.rs
// Bytecode analysis loads complete wasm binary into contract memory, overflowing heap
pub fn inspect_wasm_sections(env: Env, wasm: Bytes)""",
            "description": "Analysis utils contract attempts to inspect and parse raw compiled WASM bytecode within on-chain contract execution, exceeding the 256KB memory limit of the Soroban runtime.",
            "impact": "Contract panics with out-of-memory errors on any realistic contract bytecode (>50KB).",
            "fix": [
                "Decompose bytecode inspection into streaming chunked headers with offset indexing.",
                "Enforce strict maximum input size bounds for on-chain bytecode parsing.",
                "Offload heavy static analysis to client-side Web Workers while verifying cryptographic hashes on-chain.",
                "Add tests testing section boundary parsing with malformed and truncated WASM inputs."
            ],
            "reference": "WebAssembly Binary Encoding Specification & Soroban VM Limits."
        },
        {
            "id": 193,
            "category": "CONTRACT",
            "title": "Debugging Utils Panic Interception and Contract Call-Stack Emulation",
            "labels": ["contract", "debugging", "tooling", "production-critical"],
            "location": "contracts/debugging-utils/src/lib.rs",
            "code": """// contracts/debugging-utils/src/lib.rs:893
client.start_profile(&make_string(&env, \"fn\")).unwrap(); // E0599: no method named `unwrap` found for `()`""",
            "description": "Debugging utils contract contains 279 compiler errors in its test suite and attempts to intercept contract panics on-chain without using the standard Soroban host diagnostic logging interfaces.",
            "impact": "Developers cannot profile contract execution or inspect diagnostics during playground test runs.",
            "fix": [
                "Fix all 279 compilation errors in `contracts/debugging-utils/src/test.rs`.",
                "Integrate host diagnostic event logging (`env.logs().add(...)`) for structured profiling traces.",
                "Implement non-intrusive execution timers compatible with both testnet and local mock environments.",
                "Document profiling instrumentation patterns for playground users."
            ],
            "reference": "Soroban Host Diagnostic Logging and Environment Testutils Guide."
        },
        {
            "id": 194,
            "category": "CONTRACT",
            "title": "Emergency Pause Pattern Multi-Role Circuit Breaker and Unpause Timelock",
            "labels": ["contract", "security", "pause", "production-critical"],
            "location": "contracts/emergency-pause/src/lib.rs and contracts/pause-toggle-contract/src/lib.rs",
            "code": """// contracts/emergency-pause/src/lib.rs
pub fn set_paused(env: Env, paused: bool) {
  // Single admin can toggle pause state instantaneously without unpause timelock or guardian verification
}""",
            "description": "Emergency pause implementation gives a single private key instantaneous authority to freeze and unfreeze contract operations. A compromised key can disable pause protections right after an exploit begins.",
            "impact": "Ransom attacks where malicious admins hold contract assets hostage or unpause exploited contracts prematurely.",
            "fix": [
                "Separate roles: Guardian role can trigger immediate pause; multi-sig Admin required to unpause.",
                "Implement mandatory 24-hour unpause timelock with public event alerts.",
                "Allow user emergency withdrawals of base collateral during extended pause states (>14 days).",
                "Add test coverage for all role transitions and pause state verification."
            ],
            "reference": "OpenZeppelin Pausable / Circuit Breaker Standards."
        },
        {
            "id": 195,
            "category": "CONTRACT",
            "title": "Merkle Proof Verification Engine with Canonical Sorted Pair Hashing",
            "labels": ["contract", "cryptography", "merkle", "production-critical"],
            "location": "contracts/allowlist/src/lib.rs and contracts/sparse-merkle-registry/src/lib.rs",
            "code": """// contracts/allowlist/src/lib.rs
// Lacks sorted pair hashing; vulnerable to second-preimage attacks:
let combined = [left.as_slice(), right.as_slice()].concat();
let hash = env.crypto().sha256(&combined);""",
            "description": "Allowlist and Merkle registry contracts concatenate Merkle tree child pairs without sorting them lexicographically (`left < right`) before hashing, leaving proofs vulnerable to second-preimage attacks.",
            "impact": "Attackers can forge valid inclusion proofs for unauthorized addresses, bypassing private allowlists and airdrop claim limits.",
            "fix": [
                "Enforce canonical sorted pair hashing (`if left > right { swap }`) in all Merkle verification routines.",
                "Implement leaf domain separation prefix (`0x00`) and interior node prefix (`0x01`).",
                "Support Sparse Merkle Tree (SMT) non-inclusion proofs for identity registries.",
                "Add test vectors matching standard OpenZeppelin MerkleProof test suites."
            ],
            "reference": "OpenZeppelin MerkleProof Audit Findings & Cryptographic Best Practices."
        },
        {
            "id": 196,
            "category": "CONTRACT",
            "title": "Collateral Swap Atomic Flash Liquidation with Price Deviation Guardrails",
            "labels": ["contract", "defi", "lending", "production-critical"],
            "location": "contracts/collateral-swap/src/lib.rs",
            "code": """// contracts/collateral-swap/src/lib.rs
pub fn swap_collateral(env: Env, position_id: u64, from_token: Address, to_token: Address) {
  // Swaps collateral asset without checking post-swap position health factor!
}""",
            "description": "Collateral swap contract allows borrowers to switch backing collateral tokens. It fails to recompute health factor before finalizing the transaction, allowing users to swap into high-risk, uncollateralized positions.",
            "impact": "Borrowers can swap solid collateral for depreciated or illiquid assets, leaving lending pools holding uncollectible debt.",
            "fix": [
                "Calculate and assert that `HealthFactor_after >= HealthFactor_before` in the same atomic transaction.",
                "Enforce oracle price deviation checks between source and target collateral assets.",
                "Charge dynamic protocol switching fees to discourage predatory arbitrage.",
                "Add tests testing failed swaps when health factor falls below liquidation thresholds."
            ],
            "reference": "Aave v3 Collateral Swap Architecture."
        },
        {
            "id": 197,
            "category": "CONTRACT",
            "title": "Data Marketplace Cryptographic Leases and Time-Bound Access Tokens",
            "labels": ["contract", "data", "marketplace", "production-critical"],
            "location": "contracts/data-marketplace/src/lib.rs",
            "code": """// contracts/data-marketplace/src/lib.rs
pub fn buy_access(env: Env, buyer: Address, dataset_id: u64) {
  // Grants perpetual access flag in storage without lease duration expiration
}""",
            "description": "Data marketplace grants permanent access flags upon initial payment instead of expiring cryptographic leases, preventing dataset owners from offering recurring subscription access or revoked licensing.",
            "impact": "Inability to implement subscription models or revoke access upon breach of licensing terms.",
            "fix": [
                "Store access grants with explicit expiration timestamps: `Lease(dataset_id, buyer) -> u64`.",
                "Emit standardized access grant events containing off-chain decryption key release requests.",
                "Support pro-rata lease extensions and automated expiration cleanup.",
                "Write tests verifying access rejection once lease timestamp has passed."
            ],
            "reference": "Ocean Protocol Compute-to-Data Architecture."
        },
        {
            "id": 198,
            "category": "CONTRACT",
            "title": "Gaming Crafting Recipe Invariant Engine with Cryptographic Nonce Hashing",
            "labels": ["contract", "gaming", "nft", "production-critical"],
            "location": "contracts/gaming-crafting/src/lib.rs",
            "code": """// contracts/gaming-crafting/src/lib.rs
// Predictable pseudo-random outcome based on ledger timestamp:
let outcome = (env.ledger().timestamp() % 100) < success_rate;""",
            "description": "Crafting mechanics calculate recipe success rates and rare item drop rolls using current ledger timestamp and sequence numbers, allowing players and miners to predict crafting outcomes and game the system.",
            "impact": "Exploitation of game economy by players selectively reverting transactions to guarantee 100% rare crafting drops.",
            "fix": [
                "Implement a commit-reveal or verifiable random function (VRF) scheme for stochastic crafting outcomes.",
                "Enforce burning of input crafting materials during the commitment phase.",
                "Validate crafting recipe prerequisites (level, materials, soulbound achievements) atomically.",
                "Add property tests verifying uniform distribution of random drops over 10,000 runs."
            ],
            "reference": "Chainlink VRF Best Practices & Fair Game Design."
        },
        {
            "id": 199,
            "category": "CONTRACT",
            "title": "Job Marketplace Milestone Escrow with Multi-Sig Dispute Resolution",
            "labels": ["contract", "marketplace", "escrow", "production-critical"],
            "location": "contracts/job-marketplace/src/lib.rs",
            "code": """// contracts/job-marketplace/src/lib.rs
// Uses deprecated Cargo.toml field:
[dev_dependencies] // Deprecated syntax warning in Cargo""",
            "description": "Job marketplace escrow releases payments to freelancers without milestone validation and uses deprecated `dev_dependencies` syntax in `Cargo.toml`. Disputed jobs lack multi-signature arbitration quorums.",
            "impact": "Employer funds can be claimed prematurely or locked in disputed contracts without a legal resolution path.",
            "fix": [
                "Fix `Cargo.toml` to replace `[dev_dependencies]` with `[dev-dependencies]`.",
                "Implement milestone-based partial release escrow with buyer approval signatures.",
                "Integrate decentralized dispute resolution with appointed arbitration panels.",
                "Write tests verifying partial milestone payout and dispute return flows."
            ],
            "reference": "Freelance Escrow Standards & Smart Legal Contracts."
        },
        {
            "id": 200,
            "category": "CONTRACT",
            "title": "Lending Pool Two-Kink Variable Interest Rate Model Parameter Calibration",
            "labels": ["contract", "defi", "lending", "production-critical"],
            "location": "contracts/lending-protocol/src/lib.rs and contracts/interest-rate-model/src/lib.rs",
            "code": """// contracts/interest-rate-model/src/lib.rs
// Floating-rate kink model does not cap maximum borrow rate, risking mathematical overflow
pub fn get_borrow_rate(env: Env, utilization: u32) -> u32""",
            "description": "Lending protocol interest rate model uses uncalibrated linear slopes without a ceiling on maximum borrow rates. When utilization reaches 100%, rates spike unpredictably, destabilizing borrower positions.",
            "impact": "Catastrophic cascaded liquidations of healthy borrowers due to runaway un-capped interest rate calculations.",
            "fix": [
                "Implement standard two-kink interest rate model (Optimal Utilization, Slope 1, Slope 2).",
                "Enforce strict maximum borrow APY ceiling (e.g. 100% APY maximum).",
                "Add compounding interest rate indices with continuous per-second accrual.",
                "Test utilization curves across 0% to 100% boundary conditions with property tests."
            ],
            "reference": "Compound Finance / Aave Interest Rate Strategy Whitepapers."
        },
        {
            "id": 201,
            "category": "CONTRACT",
            "title": "Loan Syndication Multi-Lender Pro-Rata Default and Recovery Engine",
            "labels": ["contract", "defi", "syndication", "production-critical"],
            "location": "contracts/loan-syndication/src/lib.rs",
            "code": """// contracts/loan-syndication/src/lib.rs
pub fn disburse(env: Env, loan_id: u64) {
  // Disburses principal before all syndicated lenders have deposited their committed shares
}""",
            "description": "Syndicated loan contract releases principal to the borrower before all participating lenders fulfill their funding commitments, exposing participating lenders to partial-syndication default risk.",
            "impact": "Lenders take on full loan risk while borrower receives incomplete loan capital.",
            "fix": [
                "Enforce full syndication threshold requirement before principal disbursement.",
                "Implement pro-rata repayment distribution preserving fractional pennies in reserve.",
                "Support automated liquidation of borrower collateral upon debt default.",
                "Add integration tests verifying multi-lender funding, interest distribution, and default recovery."
            ],
            "reference": "LMA (Loan Market Association) Syndicated Lending Standards."
        },
        {
            "id": 202,
            "category": "CONTRACT",
            "title": "Music Licensing NFT Copyright Metadata and Split Routing",
            "labels": ["contract", "music", "nft", "production-critical"],
            "location": "contracts/music-licensing/src/lib.rs and contracts/music-royalty/src/lib.rs",
            "code": """// contracts/music-licensing/src/lib.rs
// Uses deprecated `[dev_dependencies]` in Cargo.toml and lacks ISRC audio metadata verification""",
            "description": "Music licensing contract lacks validation for standard audio recording identifiers (ISRC, ISWC) and uses deprecated Cargo keys, leaving licensing tokens unaligned with commercial music royalty distributors.",
            "impact": "Licensing tokens cannot be recognized by Web2 music distribution platforms or collection societies.",
            "fix": [
                "Update `Cargo.toml` to replace `[dev_dependencies]` with `[dev-dependencies]`.",
                "Add standardized ISRC, ISWC, and publisher split metadata fields in token issuance.",
                "Support programmatic sync and commercial public performance licensing agreements.",
                "Add unit tests validating multi-creator royalty routing upon track licensing purchase."
            ],
            "reference": "DDEX (Digital Data Exchange) Music Metadata Standards."
        },
        {
            "id": 203,
            "category": "CONTRACT",
            "title": "NFT AMM Bonding Curve Slippage Tolerance and Liquidity Provider Fee Split",
            "labels": ["contract", "nft", "amm", "production-critical"],
            "location": "contracts/nft-amm/src/lib.rs",
            "code": """// contracts/nft-amm/src/lib.rs
pub fn swap_nft_for_tokens(env: Env, pool_id: u64, token_id: u64) {
  // Sells NFT into bonding curve without maximum slippage or minimum token received checks
}""",
            "description": "NFT AMM allows traders to buy and sell NFTs along linear and exponential bonding curves without specifying minimum received token thresholds, exposing trades to frontrunning price manipulation.",
            "impact": "Traders suffer severe slippage exploitation when selling valuable NFT assets into thin liquidity pools.",
            "fix": [
                "Add `min_tokens_out` parameter to all NFT selling entrypoints.",
                "Add `max_tokens_in` parameter to all NFT purchasing entrypoints.",
                "Implement fee distribution split between pool creator and protocol treasury.",
                "Test exponential and linear curve pricing across 100 consecutive trades."
            ],
            "reference": "Sudoswap AMM Bonding Curve Formal Specifications."
        },
        {
            "id": 204,
            "category": "CONTRACT",
            "title": "NFT Fractionalization Vault Buyout Auction and Reserve Reconstitution",
            "labels": ["contract", "nft", "fractional", "production-critical"],
            "location": "contracts/nft-fractional/src/lib.rs",
            "code": """// contracts/nft-fractional/src/lib.rs
pub fn initiate_buyout(env: Env, vault_id: u64, bid_amount: i128) {
  // Allows buyout bid without requiring 100% token approval or holding period
}""",
            "description": "NFT fractionalization vault permits predatory buyers to trigger buyout auctions at low valuations during periods of low token governance participation, stealing underlying blue-chip NFTs from fractional owners.",
            "impact": "Fractional token holders lose underlying high-value NFTs without fair market compensation.",
            "fix": [
                "Require minimum reserve price floor set by token holders.",
                "Enforce a 7-day competitive English auction once a buyout bid meets the reserve price.",
                "Allow fractional holders to reject buyouts by staking a minority quorum (e.g. 15%).",
                "Add tests covering buyout initiation, counter-bidding, and NFT redemption."
            ],
            "reference": "Fractional.art Architecture and Smart Contract Vulnerability Audits."
        },
        {
            "id": 205,
            "category": "CONTRACT",
            "title": "NFT Rental Protocol Expiring Delegated Usage Rights and Collateral Leases",
            "labels": ["contract", "nft", "rental", "production-critical"],
            "location": "contracts/nft-rental/src/lib.rs",
            "code": """// contracts/nft-rental/src/lib.rs
pub fn rent(env: Env, token_id: u64, renter: Address, duration: u64) {
  // Transfers actual token ownership rather than delegating scoped user rights!
}""",
            "description": "NFT rental contract transfers underlying NFT custody directly to the renter instead of separating ownership (`ownerOf`) from usage rights (`userOf`), risking loss of the asset if the renter refuses to return it or locks it in another contract.",
            "impact": "Lenders permanently lose rented NFTs; collateral cannot be guaranteed or recovered.",
            "fix": [
                "Implement dual-role interface separating `ownerOf` (immutable lender) from `userOf` (temporary renter).",
                "Enforce automated expiration where `userOf` reverts to null once duration elapses without transaction requirements.",
                "Prohibit renters from transferring, burning, or sub-leasing rented assets.",
                "Add unit tests verifying automated access termination upon rental expiration."
            ],
            "reference": "ERC-4907: Rental NFT Standard & Soroban State Modeling."
        },
        {
            "id": 206,
            "category": "CONTRACT",
            "title": "Patent Registry Prior Art Hashing and Immutable Timestamp Attestation",
            "labels": ["contract", "patents", "rwa", "production-critical"],
            "location": "contracts/patent-registry/src/lib.rs",
            "code": """// contracts/patent-registry/src/lib.rs
pub fn register_patent(env: Env, inventor: Address, title: String, doc_hash: BytesN<32>) {
  // Overwrites existing patent registrations if duplicate doc_hash is submitted!
}""",
            "description": "Patent registry allows overwriting pre-existing document hashes without asserting prior registration uniqueness or recording historical ledger sequence proofs.",
            "impact": "Destruction of cryptographic prior-art evidence in intellectual property dispute litigation.",
            "fix": [
                "Assert that document hash does not exist prior to registration: `require(!has_patent(hash))`.",
                "Record immutable ledger sequence, block timestamp, and cryptographic inventor signature.",
                "Support patent assignment transfers with historical provenance change logs.",
                "Add test suite verifying immutable patent registration and duplicate rejection."
            ],
            "reference": "WIPO (World Intellectual Property Organization) Blockchain Attestation Standards."
        },
        {
            "id": 207,
            "category": "CONTRACT",
            "title": "Price Feed Aggregator Stale Round Detection and Circuit Breaker Thresholds",
            "labels": ["contract", "oracle", "price-feed", "production-critical"],
            "location": "contracts/price-feed-aggregator/src/lib.rs and contracts/price-aggregator/src/lib.rs",
            "code": """// contracts/price-feed-aggregator/src/lib.rs
pub fn get_latest_price(env: Env, asset: Symbol) -> i128 {
  // Returns stored price without checking timestamp staleness or min/max price bands!
}""",
            "description": "Price aggregator returns cached asset prices without checking if oracle updates have stalled past their heartbeat interval, or validating that reported prices fall within sanity boundaries.",
            "impact": "Contracts consume stale prices during market crashes or oracle outages, causing incorrect liquidations or arbitrage drain.",
            "fix": [
                "Enforce maximum staleness threshold (e.g., maximum 3,600 seconds) on all consumed oracle rounds.",
                "Implement min/max price circuit breaker bands to protect against rogue oracle feed spikes.",
                "Require median aggregation across at least 3 distinct oracle data sources.",
                "Write tests asserting transaction reversion when consuming stale or negative prices."
            ],
            "reference": "Chainlink Stale Price Detection Guidelines & Uniswap v3 Oracle Security."
        },
        {
            "id": 208,
            "category": "CONTRACT",
            "title": "Synthetic Assets Overcollateralization Ratio Enforcement and Flash Mint Safeguards",
            "labels": ["contract", "defi", "synthetics", "production-critical"],
            "location": "contracts/synthetic-assets/src/lib.rs",
            "code": """// contracts/synthetic-assets/src/lib.rs
pub fn mint_synthetic(env: Env, user: Address, asset: Symbol, amount: i128) {
  // Lacks flash-mint check; user can flash-mint synthetics to manipulate pool reserves
}""",
            "description": "Synthetic assets contract allows minting pegged derivatives without continuous collateral health checks across all collateral assets, and lacks flash-minting fee gates.",
            "impact": "Unbacked synthetic asset expansion and destabilization of synthetic token pegs.",
            "fix": [
                "Enforce minimum 150% collateralization ratio on all synthetic minting operations.",
                "Charge dynamic mint and burn stabilization fees directed to the protocol reserve.",
                "Implement automated debt ceiling limits per synthetic asset tier.",
                "Add tests testing liquidation triggers when collateral value drops below maintenance margin."
            ],
            "reference": "Synthetix Protocol Architecture & Collateralization Rules."
        },
        {
            "id": 209,
            "category": "CONTRACT",
            "title": "Warranty Management NFT Lifecycle and Claim Adjudication State Machine",
            "labels": ["contract", "rwa", "warranty", "production-critical"],
            "location": "contracts/warranty-management/src/lib.rs",
            "code": """// contracts/warranty-management/src/lib.rs
pub fn file_claim(env: Env, warranty_id: u64) {
  // Allows filing claims even after warranty expiration timestamp has passed!
}""",
            "description": "Warranty management contract does not validate warranty expiration timestamps when processing warranty claims, allowing claims to be filed indefinitely after policy termination.",
            "impact": "Manufacturers and retailers are subjected to fraudulent post-expiration warranty claims.",
            "fix": [
                "Enforce strict check: `env.ledger().timestamp() <= warranty.expiry_timestamp`.",
                "Implement a multi-stage claim state machine (`Filed -> InReview -> Approved/Rejected -> Reimbursed`).",
                "Burn or void warranty NFT upon full product replacement claim settlement.",
                "Add tests covering expired claim rejections and valid claim lifecycle transitions."
            ],
            "reference": "Commercial Product Warranty Legal Specifications & Smart Contract State Machines."
        },
        {
            "id": 210,
            "category": "CONTRACT",
            "title": "Formal Invariant Verification and Proptest Suite for Entire Workspace Contracts",
            "labels": ["contract", "formal-verification", "testing", "production-critical", "launch-gate"],
            "location": "contracts/property-testing/src/lib.rs and contracts/testing-framework/src/lib.rs",
            "code": """// contracts/property-testing/src/lib.rs
// Property testing suite only tests basic token balance transfers; lacks invariant checks for complex protocols""",
            "description": "The workspace property-testing framework lacks mathematical invariant tests for complex DeFi contracts (AMM, lending, synthetic assets, options). Contracts must have proven algebraic properties verified over millions of randomized inputs before mainnet release.",
            "impact": "Undiscovered edge cases in arithmetic or state transitions can result in multi-million dollar protocol hacks on public mainnet.",
            "fix": [
                "Implement proptest suites verifying mathematical invariants for every contract in `contracts/`.",
                "Assert conservation of value: `TotalSupply == sum(UserBalances) + sum(PoolBalances)` across all state mutations.",
                "Integrate Certora or K-Framework formal specifications for AMM and Lending Pool invariants.",
                "Enforce 100% test pass rate in CI prior to any release artifact publishing."
            ],
            "reference": "Trail of Bits Building Secure Smart Contracts & Formal Verification Guide."
        }
    ]

def get_backend_issues():
    return [
        {
            "id": 211,
            "category": "BACKEND",
            "title": "Parameterized Query Migration for 67 Raw SQL String Interpolation Vulnerabilities",
            "labels": ["backend", "security", "database", "sql-injection", "production-critical", "launch-gate"],
            "location": "backend/src/services/apiKeyService.js, fileService.js, syntheticAssetsService.js, verifyService.js, webhookService.js",
            "code": """// backend/src/services/apiKeyService.js:145
const query = `SELECT * FROM api_keys WHERE user_id = '${userId}'`; // Unsafe string interpolation!
// ESLint warning: Avoid embedding expressions in SQL strings. Use bound parameters (?) instead.""",
            "description": "ESLint flags 67 `sql-security/no-unsafe-sql-literal` warnings across backend services where SQL queries concatenate raw JavaScript variables (`${userId}`, `${tenantId}`, `${status}`) directly into queries instead of using parameterized placeholders.",
            "impact": "Exposes the PostgreSQL and SQLite databases to catastrophic SQL injection attacks, unauthorized data exfiltration, and administrative database compromise.",
            "fix": [
                "Audit all 67 flagged SQL query locations across `backend/src/services/`.",
                "Replace raw template string interpolations with Knex query builder calls or parameterized bindings (`?` or `$1, $2`).",
                "Enable ESLint rule `sql-security/no-unsafe-sql-literal` with severity `error` in `eslint.config.js` to block future unparameterized queries.",
                "Add automated security regression tests attempting SQL injection payloads against all affected service methods."
            ],
            "reference": "OWASP Top 10: A03:2021-Injection Prevention Cheat Sheet."
        },
        {
            "id": 212,
            "category": "BACKEND",
            "title": "Fix Fatal Module Resolution Typo in Signature Validation Service",
            "labels": ["backend", "bug", "crypto", "production-critical", "launch-gate"],
            "location": "backend/src/services/signatureValidationService.js:1",
            "code": """// backend/src/services/signatureValidationService.js:1
// ❌ Fatal typo:
import crypto from 'cypto';

//  Fix:
import crypto from 'node:crypto';""",
            "description": "The signature validation service imports `cypto` instead of `crypto` or `node:crypto`. This fatal typo immediately crashes `tests/signatureValidation.test.js` and prevents server startup whenever signature verification routes are invoked.",
            "impact": "Complete failure of cryptographic signature verification across authentication and transaction signing endpoints.",
            "fix": [
                "Correct the import statement to `import crypto from 'node:crypto';`.",
                "Verify all cryptographic keypair verification routines in `signatureValidationService.js`.",
                "Run `npm test tests/signatureValidation.test.js` and verify 100% pass rate.",
                "Add a pre-commit lint rule detecting unresolvable package imports across all backend files."
            ],
            "reference": "Node.js Built-in Modules Documentation (`node:crypto`)."
        },
        {
            "id": 213,
            "category": "BACKEND",
            "title": "Schema Validator Engine Expansion with Native v.array Validation",
            "labels": ["backend", "validation", "schemas", "production-critical", "launch-gate"],
            "location": "backend/src/utils/schemaValidator.js:260 and backend/src/schemas/validationSchemas.js:81",
            "code": """// backend/src/schemas/validationSchemas.js:81
export const workspaceSyncSchema = v.object({
  favorites: v.array().optional(), // TypeError: _schemaValidator.v.array is not a function!
});""",
            "description": "`validationSchemas.js` attempts to validate arrays using `v.array()`. However, `v` in `schemaValidator.js` only exports `string`, `number`, `boolean`, and `object`. This crashes `tests/validationMiddleware.test.js` and breaks workspace synchronization.",
            "impact": "Crashes workspace cloud synchronization routes on startup, preventing multi-file contract persistence.",
            "fix": [
                "Implement `ArrayField` class in `backend/src/utils/schemaValidator.js` with element-type schema support.",
                "Export `array: (itemSchema) => new ArrayField(itemSchema)` in the exported `v` engine object.",
                "Support optional, required, min-length, and max-length constraints on array fields.",
                "Verify `tests/validationMiddleware.test.js` passes completely."
            ],
            "reference": "Soroban Playground Lightweight Validation Engine Specification."
        },
        {
            "id": 214,
            "category": "BACKEND",
            "title": "QueryBuilder Database Execution Engine Integration in Events Route",
            "labels": ["backend", "events", "database", "production-critical", "launch-gate"],
            "location": "backend/src/routes/v1/events.js:114 and backend/src/services/queryBuilder.js",
            "code": """// backend/src/routes/v1/events.js:114
const rows = await eventBuilder.execute(sql, params); // TypeError: eventBuilder.execute is not a function!
// QueryBuilder only constructs SQL strings; it has no database execution capability.""",
            "description": "The `/api/v1/events/query` route invokes `eventBuilder.execute(sql, params)`, but `QueryBuilder` is strictly a query generation utility without a database handle. The resulting runtime exception returns HTTP 400 with `{ error: \"eventBuilder.execute is not a function\" }`.",
            "impact": "All contract event querying and filtering endpoints fail with HTTP 400 errors, breaking frontend event streams.",
            "fix": [
                "Import `databaseService` in `backend/src/routes/v1/events.js`.",
                "Execute the compiled query via `await databaseService.query(sql, params)`.",
                "Run `tests/cursorPagination.test.js` and verify HTTP 200 response with cursor edges and pageInfo.",
                "Document QueryBuilder separation of concerns in backend architectural documentation."
            ],
            "reference": "Backend Architecture: Decoupled Query Builder & Database Executor Pattern."
        },
        {
            "id": 215,
            "category": "BACKEND",
            "title": "Complete Missing EventSchemaService Methods for Ingest, Migration, and Drift",
            "labels": ["backend", "events", "schemas", "production-critical", "launch-gate"],
            "location": "backend/src/routes/events.js and backend/src/services/eventSchemaService.js",
            "code": """// backend/src/routes/events.js:137
const result = eventSchemaService.ingestEvent(req.body, ...);
// TypeError: _eventSchemaService.default.ingestEvent is not a function!
// Also missing: migrateEvent, detectSchemaChanges, getQualityMetrics""",
            "description": "The events routing layer calls `eventSchemaService.ingestEvent`, `eventSchemaService.migrateEvent`, `eventSchemaService.detectSchemaChanges`, and `eventSchemaService.getQualityMetrics`. None of these methods are implemented on `EventSchemaService`, causing unhandled HTTP 500 errors across `tests/eventSchema.test.js`.",
            "impact": "Contract event schema registry, schema drift detection, and event quarantine processing are completely non-functional.",
            "fix": [
                "Implement `ingestEvent(event, options)` with schema validation and automated quarantine routing.",
                "Implement `migrateEvent(event, targetVersion)` supporting sequential semantic version transforms.",
                "Implement `detectSchemaChanges(event)` comparing observed payloads against registered schemas.",
                "Implement `getQualityMetrics()` returning live quarantine and validation telemetry.",
                "Run `tests/eventSchema.test.js` and verify all 5 test suites pass."
            ],
            "reference": "Event-Driven Architecture: Event Sourcing & Schema Evolution Best Practices."
        },
        {
            "id": 216,
            "category": "BACKEND",
            "title": "Babel / CommonJS TDZ Shadowing Remediation in gRPC Proto Loader",
            "labels": ["backend", "grpc", "build", "production-critical", "launch-gate"],
            "location": "backend/src/grpc/protoLoaderOptions.js:4",
            "code": """// backend/src/grpc/protoLoaderOptions.js:4
const require = createRequire(import.meta.url);
// In Babel/Jest CommonJS transform, `const require` shadows global require causing TDZ:
// ReferenceError: Cannot access '_require' before initialization""",
            "description": "Declaring `const require = createRequire(...)` in an ES module transformed by Babel triggers variable hoisting conflicts with CommonJS's built-in `require`, crashing all tests importing gRPC services (`tests/auth.e2e.test.js`).",
            "impact": "gRPC Soroban simulation service and all end-to-end authentication tests crash on module load.",
            "fix": [
                "Refactor `protoLoaderOptions.js` to check: `const resolveRequire = typeof require !== 'undefined' ? require : createRequire(import.meta.url);`.",
                "Avoid shadowing the identifier `require` in ES/CJS hybrid modules.",
                "Verify `tests/auth.e2e.test.js` runs without gRPC proto initialization errors."
            ],
            "reference": "Node.js ESM / CommonJS Interoperability Guidelines."
        },
        {
            "id": 217,
            "category": "BACKEND",
            "title": "Unified Redis Connection Pool with Cluster Failover and Sentinel Backoff",
            "labels": ["backend", "redis", "caching", "production-critical"],
            "location": "backend/src/services/redisService.js and backend/src/services/cacheService.js",
            "code": """// backend/src/services/cacheService.js
const redisClient = createClient({ url: 'redis://localhost:6379' });
// Hardcoded localhost URL; ignores REDIS_URL environment variable and cluster config""",
            "description": "Dual disjoint Redis clients exist in the backend. `cacheService.js` connects unconditionally to localhost without shared connection pooling or cluster topology support, causing cache failures in production containers.",
            "impact": "Cache misses across all API instances, connection exhaustion on Redis server, and application failure during containerized orchestration.",
            "fix": [
                "Consolidate `cacheService` into a single hardened `ioredis` singleton in `redisService.js`.",
                "Inject `REDIS_URL`, `REDIS_TLS`, and cluster node endpoints via validated configuration.",
                "Implement exponential backoff with jitter on reconnect and circuit breaker fallback to in-memory LRU cache.",
                "Add Redis health check and reconnection integration tests."
            ],
            "reference": "Redis High Availability Sentinel and Cluster Setup Guide."
        },
        {
            "id": 218,
            "category": "BACKEND",
            "title": "BullMQ Worker Dead-Letter Queue (DLQ) Auto-Retry and Poison Message Quarantine",
            "labels": ["backend", "queue", "bullmq", "production-critical"],
            "location": "backend/src/workers/emailProcessor.js and backend/src/services/queueService.js",
            "code": """// backend/src/workers/emailProcessor.js
if (!validation.valid) {
  throw new JobError(`Validation failed: ${validation.errors.join('; ')}`);
} // Retries unrecoverable validation failures repeatedly until worker stalls!""",
            "description": "Background BullMQ job processors do not distinguish between transient network errors and permanent validation failures. Poison jobs (e.g. invalid emails, malformed contract compilation tasks) are retried indefinitely, clogging worker queues.",
            "impact": "Worker thread starvation, delayed compilation jobs, and queue processing deadlocks.",
            "fix": [
                "Classify job errors into retryable (`NETWORK_ERROR`, `TIMEOUT`) and non-retryable (`VALIDATION_ERROR`, `MALFORMED_INPUT`).",
                "Immediately route non-retryable jobs to a dedicated Dead-Letter Queue (DLQ) without re-attempts.",
                "Implement exponential backoff with jitter for retryable operations.",
                "Provide administrative DLQ inspection and replay REST endpoints."
            ],
            "reference": "BullMQ Advanced Error Handling & Dead Letter Queue Patterns."
        },
        {
            "id": 219,
            "category": "BACKEND",
            "title": "Stellar Horizon and Soroban RPC Load Balancer with Health Check Failover",
            "labels": ["backend", "stellar", "rpc", "production-critical"],
            "location": "backend/src/services/horizonService.js and backend/src/config/index.js",
            "code": """// backend/src/services/horizonService.js
const server = new Horizon.Server(config.stellar.horizonUrl); // Single RPC endpoint without health checking!""",
            "description": "Backend routes all Stellar network interactions through a single hardcoded RPC endpoint without health monitoring, rate-limit detection, or automatic failover across redundant RPC providers.",
            "impact": "Single-point-of-failure: if the designated RPC node experiences latency spikes or downtime, all contract compilations, simulations, and deployments fail.",
            "fix": [
                "Implement a dynamic RPC connection pool supporting multiple endpoints (Public RPC, QuickNode, Blockdaemon).",
                "Execute background health check pings (`/health`) every 10 seconds to monitor latency and ledger sync status.",
                "Automatically evict unhealthy or lagging RPC nodes from the active pool.",
                "Add circuit breakers with exponential backoff on HTTP 429 (Too Many Requests) responses."
            ],
            "reference": "Stellar Soroban RPC High Availability & Operations Guide."
        },
        {
            "id": 220,
            "category": "BACKEND",
            "title": "High-Throughput Contract Event Ingestion Engine with Reorg Safety",
            "labels": ["backend", "indexer", "events", "production-critical"],
            "location": "backend/src/services/contractEventIndexer.js and indexer/src/reorg.rs",
            "code": """// backend/src/services/contractEventIndexer.js
// Inserts events without checking for reorged ledger hashes:
await db('contract_events').insert(eventRecord);""",
            "description": "Contract event indexer inserts observed events based solely on ledger sequence numbers without verifying ledger parent hash continuity, causing duplicated or orphaned events during Stellar ledger reorganizations.",
            "impact": "Corrupted contract state diffs, phantom transactions reflected in frontend activity feeds, and inaccurate analytics.",
            "fix": [
                "Store ledger block hashes alongside sequence numbers for all ingested events.",
                "Implement reorg detection: upon hash mismatch, rollback unconfirmed ledgers and replay from the last common ancestor.",
                "Maintain a 12-ledger confirmation window for finalized transaction indexing.",
                "Add unit tests simulating 3-block ledger reorgs with event deduplication."
            ],
            "reference": "Stellar Core Ledger Finality & Reorganization Architecture."
        },
        {
            "id": 221,
            "category": "BACKEND",
            "title": "OpenTelemetry Distributed Trace Propagation Across Express, Redis, and Workers",
            "labels": ["backend", "telemetry", "tracing", "production-critical"],
            "location": "backend/src/tracing.js and backend/src/telemetry/tracer.ts",
            "code": """// backend/src/tracing.js:157
sampler: new ParentBasedSampler({ root: new CustomSampler() })
// Fails to propagate W3C traceparent headers across BullMQ job metadata!""",
            "description": "Distributed tracing is active on incoming HTTP requests but fails to propagate `traceparent` headers into Redis BullMQ background jobs or gRPC requests, breaking trace continuity across asynchronous worker boundaries.",
            "impact": "Engineers cannot trace long-running compilation or deployment bottlenecks from HTTP request through background worker execution.",
            "fix": [
                "Inject active OpenTelemetry context into BullMQ job payload headers (`job.data._traceContext`).",
                "Extract trace context in `worker.js` and wrap job execution in a child span.",
                "Fix `tests/tracing.test.js` state leakage where `config.tracing.enabled = false` breaks subsequent tests.",
                "Configure Jaeger and OTLP exporters with environment-driven endpoints."
            ],
            "reference": "W3C Trace Context Specification & OpenTelemetry Node.js Instrumentation."
        },
        {
            "id": 222,
            "category": "BACKEND",
            "title": "JWT Revocation Engine using Redis Bloom Filter for Sub-Millisecond Auth Checks",
            "labels": ["backend", "auth", "security", "production-critical"],
            "location": "backend/src/middleware/auth.js and backend/src/services/authService.js",
            "code": """// backend/src/middleware/auth.js
const decoded = jwt.verify(token, config.jwt.secret);
// Validates signature and expiry only; does not check whether user logged out or token was revoked!""",
            "description": "JWT authentication middleware only validates cryptographic signatures and expiration timestamps. Stolen tokens remain valid until expiration even after users change passwords or log out.",
            "impact": "Security vulnerability: revoked session tokens can still access protected API resources.",
            "fix": [
                "Implement token revocation blacklist using Redis Bloom filter for $O(1)$ sub-millisecond lookups.",
                "Store token `jti` (JWT ID) in Redis with TTL matching token expiration upon user logout.",
                "Add database verification for user password version / revocation epochs.",
                "Write tests asserting that revoked tokens are rejected immediately with HTTP 401."
            ],
            "reference": "OWASP JSON Web Token Security Cheat Sheet: Token Revocation."
        },
        {
            "id": 223,
            "category": "BACKEND",
            "title": "Strict Zod Request Body and Parameter Sanitization on All Mutating API Routes",
            "labels": ["backend", "validation", "security", "production-critical"],
            "location": "backend/src/middleware/validationMiddleware.js and backend/src/routes/api.js",
            "code": """// backend/src/routes/v1/notary.js
router.post('/notarize', async (req, res) => {
  // Accepts req.body.fileHash without verifying 64-character hex format!
});""",
            "description": "Multiple API routes accept user payloads without verifying string formats, boundary lengths, or unexpected object keys, leading to unhandled runtime exceptions or malformed database inserts.",
            "impact": "API vulnerability to malformed payloads, payload smuggling, and denial-of-service crashes.",
            "fix": [
                "Enforce Zod schemas on all `POST`, `PUT`, `PATCH`, and `DELETE` endpoints.",
                "Reject unexpected object keys using Zod `.strict()` mode.",
                "Standardize 400 Bad Request error response payloads with structured field path and error details.",
                "Verify `tests/notary.test.js` rejects invalid hashes and oversized metadata."
            ],
            "reference": "Robust APIs: Input Validation and Schema Enforcement with Zod."
        },
        {
            "id": 224,
            "category": "BACKEND",
            "title": "Multi-Tenant Workspace Document Synchronization with CRDT and Yjs Storage",
            "labels": ["backend", "collaboration", "crdt", "production-critical"],
            "location": "backend/src/services/workspaceService.js and backend/src/services/syncService.js",
            "code": """// backend/src/services/workspaceService.js
// Last-write-wins overwrites entire files, destroying concurrent edits:
await db('workspace_files').where({ id }).update({ content: req.body.content });""",
            "description": "Workspace synchronization overwrites file contents wholesale based on last-write-wins, destroying collaborative edits when multiple developers work on multi-file contract projects simultaneously.",
            "impact": "Silent code corruption and lost work during collaborative developer sessions.",
            "fix": [
                "Integrate Yjs binary update encoding (`Y.applyUpdate`) into backend sync endpoints.",
                "Persist document state vectors and incremental delta updates in PostgreSQL.",
                "Broadcast incremental updates via WebSocket rooms keyed by project ID.",
                "Add concurrent editing tests validating conflict-free document convergence."
            ],
            "reference": "Yjs CRDT Architecture & Real-Time Collaborative Editing."
        },
        {
            "id": 225,
            "category": "BACKEND",
            "title": "Dual-Tier Rate Limiting Architecture for IP Addresses and Stellar Public Keys",
            "labels": ["backend", "rate-limiting", "security", "production-critical"],
            "location": "backend/src/middleware/rateLimiter.js and backend/src/middleware/mutatingRouteLimiter.js",
            "code": """// backend/src/middleware/rateLimiter.js
const limiter = rateLimit({ windowMs: 15 * 60 * 1000, max: 100 });
// Only keys by client IP address; NAT proxies or corporate VPNs cause mass false-positive 429s!""",
            "description": "Rate limiting is keyed exclusively by client IP address. When developers share office networks or VPNs, the entire team is blocked. Furthermore, malicious users can bypass limits by rotating IP addresses.",
            "impact": "Denial-of-service for legitimate teams behind corporate NATs, and vulnerability to distributed denial-of-service.",
            "fix": [
                "Implement dual-tier rate limiting: IP-based limits for unauthenticated traffic, Stellar public key limits for authenticated calls.",
                "Use Redis token bucket algorithm with sliding window counters.",
                "Expose `X-RateLimit-Limit`, `X-RateLimit-Remaining`, and `Retry-After` HTTP headers on all responses.",
                "Add whitelist bypass for authenticated internal service accounts."
            ],
            "reference": "IETF RFC 6585: Additional HTTP Status Codes & Rate Limiting Headers."
        },
        {
            "id": 226,
            "category": "BACKEND",
            "title": "Contract Verification Service Deterministic Bytecode Compilation Pipeline",
            "labels": ["backend", "verification", "compiler", "production-critical"],
            "location": "backend/src/services/verifyService.js and backend/src/services/compiler/compilerService.js",
            "code": """// backend/src/services/verifyService.js:269
// Unstaged edits and raw SQL queries without deterministic compiler container pinning""",
            "description": "Contract verification compares deployed on-chain bytecode against locally compiled source code. The compilation environment does not pin exact Rustc versions, Soroban SDK patch versions, or compiler optimization flags (`opt-level = \"z\"`), resulting in verification hash mismatches.",
            "impact": "Legitimate smart contract authors cannot verify source code on the playground explorer.",
            "fix": [
                "Execute verification builds inside pinned Docker containers matching exact build environments.",
                "Extract and verify embedded build metadata and contract specifications via `soroban-spec`.",
                "Sanitize and parameterize all verification database queries in `verifyService.js`.",
                "Add automated verification tests asserting identical bytecode hashes across multiple compile runs."
            ],
            "reference": "Sourcify / Etherscan Smart Contract Verification Architectures."
        },
        {
            "id": 227,
            "category": "BACKEND",
            "title": "Prometheus Custom Metrics Exporter for Event Ingestion and RPC Latency",
            "labels": ["backend", "metrics", "monitoring", "production-critical"],
            "location": "backend/src/routes/metrics.js and backend/tests/metricsExporter.test.js",
            "code": """// backend/tests/metricsExporter.test.js:236
expect(eventQuarantineSize.config.name).toBe('event_quarantine_size');
// TypeError: Cannot read properties of undefined (reading 'name')""",
            "description": "Prometheus metric registrations for event schema quarantine size, breaking changes, and oracle proof dead-letters fail in `tests/metricsExporter.test.js` due to missing metric instances or label name mismatches.",
            "impact": "Production monitoring dashboards (Grafana) receive zero metrics for event processing errors and RPC failures.",
            "fix": [
                "Correct Prometheus metric definitions in `backend/src/routes/metrics.js`.",
                "Register `event_quarantine_size` as Gauge and `event_schema_breaking_changes_total` as Counter with `event_type` label.",
                "Ensure metric names and label structures align with `tests/metricsExporter.test.js`.",
                "Expose `/metrics` endpoint protected by internal VPC network policies."
            ],
            "reference": "Prometheus Metric Naming Best Practices & OpenTelemetry Integration."
        },
        {
            "id": 228,
            "category": "BACKEND",
            "title": "Zero-Downtime PostgreSQL Database Migrations and Table Partitioning",
            "labels": ["backend", "database", "migrations", "production-critical"],
            "location": "backend/src/database/migrations/ and backend/knexfile.js",
            "code": """// backend/src/database/migrations/20261021000011_rls_policies.js
// Table alterations acquire exclusive table locks (ACCESS EXCLUSIVE) blocking live queries""",
            "description": "Database migrations execute table alterations without `CONCURRENTLY` modifiers on index creation or safe lock timeouts. Applying migrations on tables with millions of event records locks tables and causes API downtime.",
            "impact": "Production downtime and dropped API requests during database schema migrations.",
            "fix": [
                "Set lock timeouts (`SET lock_timeout = '3s';`) on all Knex migrations.",
                "Create new indexes using `CREATE INDEX CONCURRENTLY`.",
                "Implement table partitioning by month for high-volume audit logs and contract event tables.",
                "Validate rollbacks for every migration script in CI test pipelines."
            ],
            "reference": "PostgreSQL Zero-Downtime Database Migrations Handbook."
        },
        {
            "id": 229,
            "category": "BACKEND",
            "title": "Webhook Notification Engine with HMAC-SHA256 Signature Header and Retry Backoff",
            "labels": ["backend", "webhooks", "security", "production-critical"],
            "location": "backend/src/services/webhookService.js and backend/docs/webhook_signature_engine.md",
            "code": """// backend/src/services/webhookService.js:250
// Embeds variables into SQL queries and dispatches HTTP requests without timeout limits:
const res = await fetch(subscription.url, { method: 'POST', body });""",
            "description": "Webhook delivery service executes external HTTP POST calls without connection timeouts. If an endpoint hangs, the worker thread is blocked indefinitely. Furthermore, payload signatures are missing timestamp replay protections.",
            "impact": "Worker starvation, denial of service from slow webhook consumers, and vulnerable webhook delivery.",
            "fix": [
                "Sign all payloads with `Stellar-Signature: t=timestamp,v1=hmac_sha256(secret, t.payload)`.",
                "Enforce strict 5-second fetch timeouts using `AbortController`.",
                "Implement exponential backoff retry policy (1m, 5m, 15m, 1h) before marking webhooks as deactivated.",
                "Sanitize all database queries in `webhookService.js` to eliminate ESLint SQL warnings."
            ],
            "reference": "Stripe Webhook Signature Verification and Delivery Architecture."
        },
        {
            "id": 230,
            "category": "BACKEND",
            "title": "GraphQL Query Complexity Analysis and Persisted Query Whitelisting",
            "labels": ["backend", "graphql", "security", "production-critical"],
            "location": "backend/src/graphql/index.js and backend/tests/graphql.e2e.test.js",
            "code": """// backend/src/graphql/index.js
// Yoga server accepts arbitrary nested queries without depth or complexity limiters:
const yoga = createYoga({ schema });""",
            "description": "The GraphQL endpoint accepts deeply nested recursive queries (e.g., `projects { files { project { files { ... } } } }`), allowing attackers to launch denial-of-service attacks by exhausting server memory and CPU.",
            "impact": "GraphQL endpoint vulnerability to query depth denial-of-service and database saturation.",
            "fix": [
                "Install and configure `graphql-query-complexity` with a maximum score limit per query (e.g. 500 points).",
                "Enforce maximum query depth of 5 levels.",
                "Require Persisted Queries in production, rejecting ad-hoc arbitrary GraphQL strings.",
                "Add test suite verifying rejection of malicious recursive GraphQL queries."
            ],
            "reference": "OWASP GraphQL Security Cheat Sheet: Query Depth and Complexity Analysis."
        },
        {
            "id": 231,
            "category": "BACKEND",
            "title": "Soroban WASM Compilation Sandbox with Process Isolation and Memory Walls",
            "labels": ["backend", "compiler", "sandbox", "security", "production-critical"],
            "location": "backend/src/services/compiler/compilerService.js and backend/src/services/executionSandbox.js",
            "code": """// backend/src/services/compiler/compilerService.js
// Spawns cargo build child processes directly on host without memory or CPU cgroups:
execFile('cargo', ['build', '--target', 'wasm32-unknown-unknown', ...]);""",
            "description": "Smart contract compilation compiles user-submitted Rust source code directly on the host machine. Malicious build scripts (`build.rs`) or memory-intensive macros can execute arbitrary code on the server or exhaust host RAM.",
            "impact": "Remote code execution (RCE) vulnerability and host server crash via malicious contract compilation payloads.",
            "fix": [
                "Compile all untrusted user contracts inside ephemeral, network-isolated Docker containers or Linux namespaces.",
                "Enforce strict memory limits (512MB RAM) and CPU limits (1 vCPU, 30s timeout) via cgroups.",
                "Disable `build.rs` execution and network access during contract compilation.",
                "Add automated security tests verifying sandbox escape prevention."
            ],
            "reference": "Rust Playground Sandboxing Architecture & Linux Cgroups Isolation."
        },
        {
            "id": 232,
            "category": "BACKEND",
            "title": "Audit Log Partitioning and Tamper-Evident SHA-256 Hash Chaining",
            "labels": ["backend", "audit", "security", "compliance", "production-critical"],
            "location": "backend/src/services/auditService.js and backend/tests/auditPartitioning.integration.test.js",
            "code": """// backend/src/services/auditService.js
// Writes audit records without cryptographic link to previous record:
await db('audit_logs').insert({ action, actor, timestamp });""",
            "description": "Audit logging inserts plain database records without cryptographic integrity chaining. A compromised database administrator or attacker can alter or delete audit entries without detection.",
            "impact": "Non-compliance with SOC2 / ISO 27001 audit integrity requirements; unprovable forensic audit trails.",
            "fix": [
                "Implement cryptographic hash chaining: `record.hash = sha256(prev_hash + record_data)`.",
                "Store hourly root state hashes on the Stellar blockchain or immutable storage bucket.",
                "Configure PostgreSQL partition pruning by calendar month for high performance.",
                "Add test asserting that altering any historical record invalidates the audit chain."
            ],
            "reference": "NIST Special Publication 800-92: Guide to Computer Security Log Management."
        },
        {
            "id": 233,
            "category": "BACKEND",
            "title": "WebSocket Connection Lifecycle and Zombie Connection Pruning",
            "labels": ["backend", "websocket", "realtime", "production-critical"],
            "location": "backend/src/services/websocketService.js and backend/tests/websocket.heartbeat.test.js",
            "code": """// backend/src/services/websocketService.js
// Lacks server-side ping/pong heartbeat timer; dead client sockets remain open forever!""",
            "description": "WebSocket server does not send scheduled ping packets or terminate unresponsive sockets. Network disconnects leave ghost socket connections allocated in Node memory, eventually causing file descriptor exhaustion.",
            "impact": "Server memory leak, socket descriptor exhaustion, and inability to accept new live connections.",
            "fix": [
                "Implement a 30-second ping interval terminating sockets that fail to return pong frames within 5 seconds.",
                "Clean up user subscription channels and session caches on connection close.",
                "Support reconnect authorization handshakes with resume tokens.",
                "Verify `tests/websocket.heartbeat.test.js` passes under connection drop conditions."
            ],
            "reference": "RFC 6455: The WebSocket Protocol & High-Concurrency Node.js WebSocket Architectures."
        },
        {
            "id": 234,
            "category": "BACKEND",
            "title": "IPFS Storage Gateway Failover with Content Address Verification",
            "labels": ["backend", "ipfs", "storage", "production-critical"],
            "location": "backend/src/services/ipfsService.js and backend/src/routes/ipfs.js",
            "code": """// backend/src/services/ipfsService.js
// Single Pinata gateway URL without response validation:
const response = await fetch(`https://gateway.pinata.cloud/ipfs/${cid}`);""",
            "description": "IPFS upload and retrieval relies on a single third-party gateway without fallback routing or verification that downloaded payloads match the expected cryptographic CID (Content Identifier) hash.",
            "impact": "Corrupted or spoofed NFT metadata, contract artifacts, and images delivered to clients during gateway outages.",
            "fix": [
                "Implement multi-gateway failover pool (Cloudflare, IPFS.io, Pinata, Infura).",
                "Verify downloaded bytes match SHA-256 / Multihash CID before caching or returning to clients.",
                "Implement local caching of resolved IPFS documents in S3/Redis.",
                "Add integration tests testing automatic fallback upon gateway HTTP 504 timeout."
            ],
            "reference": "IPFS Content Addressing & Gateway Security Specification."
        },
        {
            "id": 235,
            "category": "BACKEND",
            "title": "Dynamic Feature Flag Service with Percentage Rollouts and Segment Rules",
            "labels": ["backend", "feature-flags", "configuration", "production-critical"],
            "location": "backend/src/services/featureFlagService.js and backend/tests/featureFlags.test.js",
            "code": """// backend/tests/featureFlags.test.js:153
app = express(); // TypeError: express is not a function!
// Express mock in featureFlags test shadows express factory function""",
            "description": "Feature flag service lacks targeted percentage rollouts and environment-scoped evaluation. Furthermore, `tests/featureFlags.test.js` crashes because `express` was incorrectly mocked in the test suite.",
            "impact": "Unable to execute canary deployments or gradual feature releases on production networks.",
            "fix": [
                "Fix test harness in `tests/featureFlags.test.js` to correctly instantiate the Express router.",
                "Implement MurmurHash3-based percentage rollout evaluation per user public key.",
                "Support user segment targeting (admin, beta-testers, network-specific).",
                "Provide cache invalidation across cluster instances via Redis Pub/Sub."
            ],
            "reference": "Martin Fowler: Feature Toggles (Feature Flags) Architectural Patterns."
        },
        {
            "id": 236,
            "category": "BACKEND",
            "title": "S3/R2 Multipart Upload Streaming with ETag Checksum Validation",
            "labels": ["backend", "storage", "s3", "production-critical"],
            "location": "backend/src/services/fileStorageService.js and backend/tests/fileStorageService.test.js",
            "code": """// backend/src/services/fileStorageService.js
// Buffers entire file uploads into server memory before transferring to S3!""",
            "description": "File storage service reads complete uploaded files (WASM binaries, compilation archives, contract source bundles) into Node.js buffer memory before dispatching to S3/Cloudflare R2, risking out-of-memory crashes on concurrent uploads.",
            "impact": "Server OOM crashes when multiple users upload compiled contracts or project archives concurrently.",
            "fix": [
                "Stream file uploads directly from HTTP multipart requests to S3 using `@aws-sdk/lib-storage` `Upload`.",
                "Verify MD5 / SHA-256 checksums against S3 ETag upon upload completion.",
                "Enforce 25MB maximum upload limit via streaming byte counters.",
                "Run `tests/fileStorageService.test.js` and verify streaming multipart tests pass."
            ],
            "reference": "AWS S3 Multipart Upload Streaming Best Practices in Node.js."
        },
        {
            "id": 237,
            "category": "BACKEND",
            "title": "Intrusion Detection Middleware and Automated Malicious IP Jailing",
            "labels": ["backend", "security", "firewall", "production-critical"],
            "location": "backend/src/middleware/intrusionDetection.js",
            "code": """// backend/src/middleware/intrusionDetection.js:136
// Embeds expressions in SQL strings and lacks Redis-backed distributed jailing across cluster nodes""",
            "description": "Intrusion detection middleware tracks suspicious scanning behavior in local memory rather than a shared Redis cluster cache, and embeds variables into SQL statements, triggering security alerts.",
            "impact": "Malicious actors scanning for vulnerabilities bypass detection by distributing attacks across cluster instances.",
            "fix": [
                "Store suspicious IP penalty scores in Redis with a 24-hour decay window.",
                "Automatically jail IPs that accumulate >100 penalty points, returning immediate HTTP 403.",
                "Sanitize all SQL logging queries in `intrusionDetection.js`.",
                "Add test suite verifying automatic jailing after path traversal or SQL injection attempts."
            ],
            "reference": "OWASP Automated Threat Handbook & Web Application Firewall Tuning."
        },
        {
            "id": 238,
            "category": "BACKEND",
            "title": "Email Notification Worker Template Engine with HTML Sanitization",
            "labels": ["backend", "email", "security", "production-critical"],
            "location": "backend/src/workers/emailProcessor.js and backend/tests/emailProcessor.test.js",
            "code": """// backend/tests/emailProcessor.test.js:140
// Test expects empty subject to default to '(no subject)', but processor throws Validation failed!""",
            "description": "`tests/emailProcessor.test.js` contains contradictory expectations: the test expects empty subject strings to default to `'(no subject)'`, but `validateEmailInput` rejects them with `Validation failed`. Furthermore, outgoing HTML emails are not sanitized against CSS injection.",
            "impact": "Failing email processor tests and vulnerability to HTML/CSS injection in email notifications.",
            "fix": [
                "Align `emailProcessor.js` to sanitize inputs and provide default `(no subject)` when empty.",
                "Sanitize all HTML email template variables using DOMPurify before rendering.",
                "Verify `tests/emailProcessor.test.js` passes 100% of its test cases.",
                "Configure DKIM, SPF, and DMARC header verification in production SMTP dispatchers."
            ],
            "reference": "Transactional Email Security & Delivery Standards (RFC 6376, RFC 7208)."
        },
        {
            "id": 239,
            "category": "BACKEND",
            "title": "API Key Scoped Permissions Engine with Rolling Key Rotation",
            "labels": ["backend", "auth", "api-keys", "production-critical"],
            "location": "backend/src/services/apiKeyService.js",
            "code": """// backend/src/services/apiKeyService.js:145
// Stores plaintext API keys without SHA-256 hashing in the database!""",
            "description": "API key service stores raw API keys in database columns without one-way cryptographic hashing. If the database is compromised, all user API keys are exposed immediately.",
            "impact": "Catastrophic exposure of user and organization API keys upon database compromise.",
            "fix": [
                "Store only SHA-256 hashes of API keys (`key_hash`); display raw key to user only once upon creation.",
                "Implement granular permission scopes (`contracts:read`, `contracts:compile`, `contracts:deploy`).",
                "Support dual active keys during rolling zero-downtime key rotation windows.",
                "Sanitize all SQL queries in `apiKeyService.js` to eliminate ESLint warnings."
            ],
            "reference": "NIST SP 800-63B: Digital Identity Guidelines - Authentication & Lifecycle."
        },
        {
            "id": 240,
            "category": "BACKEND",
            "title": "Automated SQLite to PostgreSQL Data Migration Engine",
            "labels": ["backend", "database", "migration", "production-critical"],
            "location": "backend/src/services/migrationService.js and backend/src/database/schema.sql",
            "code": """// backend/src/services/migrationService.js:114
// Raw SQL strings embedded without dialect handling between SQLite and PostgreSQL""",
            "description": "Migration utility contains dialect-specific syntax differences between local development SQLite and production PostgreSQL, causing schema migration crashes when deploying on production Postgres clusters.",
            "impact": "Failed database initialization and data corruption during enterprise PostgreSQL deployment.",
            "fix": [
                "Standardize migration scripts to use dialect-agnostic Knex schema builder syntax.",
                "Map SQLite datatypes (`DATETIME`, `BLOB`) cleanly to PostgreSQL equivalents (`TIMESTAMPTZ`, `BYTEA`).",
                "Sanitize all query strings in `migrationService.js`.",
                "Add automated dual-database migration tests running against both SQLite and PostgreSQL in CI."
            ],
            "reference": "Knex.js Multi-Dialect Migration Best Practices."
        },
        {
            "id": 241,
            "category": "BACKEND",
            "title": "Stellar Horizon Transaction Submission with Managed Fee Bump Protocol (SEP-0029)",
            "labels": ["backend", "stellar", "transactions", "production-critical"],
            "location": "backend/src/services/stellar/feeBumpService.js and backend/src/services/deployService.js",
            "code": """// backend/src/services/deployService.js
// Submits raw transactions without dynamic surge pricing or fee-bump wrapping!""",
            "description": "Deployer service submits contract deployment transactions with static base fees. During periods of Stellar network congestion, transactions become stuck in the mempool without automated fee-bumping.",
            "impact": "Contract deployments stall indefinitely during testnet/mainnet network surges.",
            "fix": [
                "Implement automated fee bumping using Stellar Fee-Bump Transactions (SEP-0029).",
                "Poll the Horizon `/fee_stats` endpoint to compute dynamic base fee percentiles (P90).",
                "Automatically resubmit stalled transactions with an incremented fee after 30 seconds.",
                "Add test coverage simulating stuck transactions and fee-bump resolution."
            ],
            "reference": "Stellar Consensus Protocol: Fee-Bump Transactions & Surge Pricing."
        },
        {
            "id": 242,
            "category": "BACKEND",
            "title": "Soroban RPC Simulation Engine CPU and Memory Footprint Accurate Accounting",
            "labels": ["backend", "soroban", "simulation", "production-critical"],
            "location": "backend/src/services/simulationService.js and backend/src/routes/v1/simulation.js",
            "code": """// backend/src/services/simulationService.js
// Extracts simulation results without parsing resourceFee or CPU instruction consumption""",
            "description": "Simulation service executes contract pre-flight simulations via `simulateTransaction` but fails to extract and report detailed CPU instruction count, memory usage, and storage footprint to callers.",
            "impact": "Developers cannot profile gas costs or identify resource bottlenecks prior to deploying contracts.",
            "fix": [
                "Parse `SorobanTransactionData` resources from RPC simulation responses.",
                "Extract CPU instructions, RAM footprint, and minimum required refundable fees.",
                "Expose structured resource breakdown in simulation API responses.",
                "Add unit tests asserting simulation accuracy against reference contracts."
            ],
            "reference": "Soroban RPC Documentation: Transaction Simulation & Pre-Flight Analysis."
        },
        {
            "id": 243,
            "category": "BACKEND",
            "title": "Cluster Cache Invalidation Engine using Redis Pub/Sub Event Triggers",
            "labels": ["backend", "cache", "redis", "clustering", "production-critical"],
            "location": "backend/src/services/cacheService.js and backend/cluster.js",
            "code": """// backend/cluster.js
// Forked cluster worker processes maintain local memory caches that fall out of sync!""",
            "description": "When the backend runs in multi-core cluster mode (`cluster.js`), local in-memory caches on individual workers become inconsistent when one worker mutates state without notifying sibling workers.",
            "impact": "Users receive stale data depending on which worker process serves their HTTP request.",
            "fix": [
                "Implement a distributed cache invalidation bus using Redis Pub/Sub (`cache:invalidate`).",
                "Subscribe all cluster worker processes to invalidation channels on startup.",
                "Purge local in-memory LRU cache entries immediately upon receiving pub/sub invalidation events.",
                "Add multi-process cluster tests verifying instantaneous cache eviction across workers."
            ],
            "reference": "Distributed Caching Patterns: Cache-Aside with Invalidation Bus."
        },
        {
            "id": 244,
            "category": "BACKEND",
            "title": "Strict HTTP Security Headers Enforcement with Dynamic CSP Nonce",
            "labels": ["backend", "security", "headers", "production-critical"],
            "location": "backend/src/middleware/security.js and backend/src/server.js",
            "code": """// backend/src/server.js
// Uses generic Helmet defaults without HSTS preloading or Content-Security-Policy nonces""",
            "description": "Helmet configuration lacks HSTS `preload` directives, explicit `Permissions-Policy`, and dynamic Content Security Policy (CSP) nonces for inline documentation widgets.",
            "impact": "Vulnerability to man-in-the-middle attacks, clickjacking, and browser capability exploitation.",
            "fix": [
                "Configure HSTS with `maxAge: 31536000`, `includeSubDomains: true`, and `preload: true`.",
                "Enforce strict `Permissions-Policy` disabling microphone, camera, and geolocation access.",
                "Inject cryptographically secure random nonces (`crypto.randomBytes(16)`) on all HTML response headers.",
                "Verify A+ rating on Mozilla Observatory security scans."
            ],
            "reference": "Mozilla Observatory Security Guidelines & Helmet.js Production Best Practices."
        },
        {
            "id": 245,
            "category": "BACKEND",
            "title": "Cluster Process Supervisor with Zero-Downtime Worker Reload and Graceful Drain",
            "labels": ["backend", "cluster", "devops", "production-critical"],
            "location": "backend/cluster.js and backend/ecosystem.config.cjs",
            "code": """// backend/cluster.js
process.on('SIGTERM', () => {
  process.exit(0); // Terminates immediately, killing in-flight compilation requests!
});""",
            "description": "Cluster supervisor terminates immediately upon receiving `SIGTERM` without allowing active HTTP requests, contract compilations, or background queue jobs to complete.",
            "impact": "502 Bad Gateway errors and truncated contract builds during container deployments and rolling updates.",
            "fix": [
                "Implement graceful shutdown sequence: stop accepting new connections, allow active requests up to 15s to complete.",
                "Drain active BullMQ workers before process exit.",
                "Support rolling zero-downtime worker restarts on `SIGHUP`.",
                "Add integration tests verifying zero dropped requests during rolling supervisor restarts."
            ],
            "reference": "Node.js Cluster Best Practices & Graceful Shutdown Orchestration."
        },
        {
            "id": 246,
            "category": "BACKEND",
            "title": "Synthetic Assets Price Oracle Aggregator with Exponential Moving Average (EMA)",
            "labels": ["backend", "defi", "oracle", "production-critical"],
            "location": "backend/src/services/syntheticAssetsService.js",
            "code": """// backend/src/services/syntheticAssetsService.js:312
// Embeds expressions into SQL queries and consumes raw spot price directly without EMA smoothing""",
            "description": "Synthetic assets service computes position liquidation thresholds using instantaneous spot prices from a single oracle, exposing positions to flash-crash liquidations, and contains unparameterized SQL queries.",
            "impact": "Premature liquidation of borrower positions during momentary oracle price blips.",
            "fix": [
                "Implement Exponential Moving Average (EMA) price smoothing with configurable time constants.",
                "Reject price updates that deviate >10% from the 30-minute EMA benchmark.",
                "Parameterize all SQL statements in `syntheticAssetsService.js` to resolve ESLint warnings.",
                "Add test suite verifying price dampening during simulated volatility spikes."
            ],
            "reference": "Financial Engineering: Exponential Moving Averages in DeFi Liquidation Safeguards."
        },
        {
            "id": 247,
            "category": "BACKEND",
            "title": "Automated Disaster Recovery and Snapshot Service with AES-256-GCM S3 Backups",
            "labels": ["backend", "backup", "disaster-recovery", "security", "production-critical"],
            "location": "backend/src/services/backupService.js and src/backup_logic.rs",
            "code": """// backend/src/services/backupService.js
// Stores unencrypted database dumps in temporary folders before uploading""",
            "description": "Automated backup service creates database snapshots without encrypting files at rest before uploading to remote cloud storage, violating privacy and security compliance standards.",
            "impact": "Exposure of sensitive user project data, hashed credentials, and database contents if backup storage is breached.",
            "fix": [
                "Encrypt all database dumps using `AES-256-GCM` before streaming to remote S3 buckets.",
                "Store encryption keys in AWS KMS or HashiCorp Vault; never in code or unencrypted configs.",
                "Implement automated daily snapshot pruning with 30-day retention policies.",
                "Provide automated disaster recovery restore verification scripts in CI."
            ],
            "reference": "SOC2 Compliance Criteria: Backup Encryption and Disaster Recovery Verification."
        },
        {
            "id": 248,
            "category": "BACKEND",
            "title": "Swagger/OpenAPI 3.1 Spec Auto-Synchronization with Route Validation Schemas",
            "labels": ["backend", "openapi", "documentation", "production-critical"],
            "location": "backend/src/docs/openapiSpec.ts and backend/tests/swagger.test.js",
            "code": """// backend/src/docs/openapiSpec.ts
// Static documentation contains outdated request/response models that diverge from actual routes""",
            "description": "OpenAPI documentation is maintained manually as static TypeScript objects. As backend routes evolved, request parameters and response models diverged, misleading API consumers.",
            "impact": "Broken client SDK generators and inaccurate documentation for developers integrating with the playground.",
            "fix": [
                "Generate OpenAPI 3.1 specifications dynamically from Zod route validation schemas.",
                "Expose `/api-docs` Swagger UI and `/docs/openapi.json` endpoints.",
                "Add automated CI validation verifying that every registered route has an accurate OpenAPI specification.",
                "Verify `tests/swagger.test.js` passes without validation warnings."
            ],
            "reference": "OpenAPI Specification v3.1.0 & Zod-to-OpenAPI Tooling."
        },
        {
            "id": 249,
            "category": "BACKEND",
            "title": "DataLoader Batching and Caching Engine for GraphQL Project and File Traversal",
            "labels": ["backend", "graphql", "performance", "production-critical"],
            "location": "backend/src/graphql/loaders/ and backend/tests/graphql.dataloaders.test.js",
            "code": """// backend/tests/graphql.dataloaders.test.js:316
expect(res.body.errors).toBeUndefined();
// Received error: \"Forbidden: You do not own this project\" (Missing authentication context)""",
            "description": "`tests/graphql.dataloaders.test.js` fails because DataLoader batching queries execute without valid user authentication context, and redundant SQL queries are executed during nested file-project lookups ($N+1$ query problem).",
            "impact": "Excessive database load and 10x slower response times when loading complex multi-file projects.",
            "fix": [
                "Implement per-request DataLoader instances for `ProjectLoader` and `FileLoader`.",
                "Inject proper mock user authentication context into DataLoader test fixtures.",
                "Batch child file queries into a single `WHERE project_id IN (...)` SQL statement.",
                "Run `tests/graphql.dataloaders.test.js` and verify exactly 2 SQL queries are issued for $N$ projects."
            ],
            "reference": "GraphQL DataLoader Architecture & Solving the N+1 Query Problem."
        },
        {
            "id": 250,
            "category": "BACKEND",
            "title": "Mutual TLS (mTLS) Authentication for Internal gRPC Service Communications",
            "labels": ["backend", "grpc", "security", "mtls", "production-critical"],
            "location": "backend/src/grpc/server.js and backend/src/grpc/client.js",
            "code": """// backend/src/grpc/server.js
server.bindAsync('0.0.0.0:50051', ServerCredentials.createInsecure(), ...); // Insecure unencrypted gRPC!""",
            "description": "Internal gRPC services communicate using plaintext `ServerCredentials.createInsecure()`, allowing attackers with local network access to eavesdrop on simulation payloads and authentication secrets.",
            "impact": "Vulnerability to eavesdropping and lateral movement across internal microservices.",
            "fix": [
                "Implement mutual TLS (mTLS) authentication requiring client and server certificate verification.",
                "Inject X.509 certificates and private keys via environment variables or Kubernetes secrets.",
                "Enforce TLS 1.3 cipher suites for all gRPC communication.",
                "Add integration tests verifying rejection of unauthenticated or expired client certificates."
            ],
            "reference": "gRPC Security Best Practices: Authentication and Encryption with mTLS."
        },
        {
            "id": 251,
            "category": "BACKEND",
            "title": "Notary Verification Service SHA-256 Hash and Metadata Validation",
            "labels": ["backend", "notary", "validation", "production-critical"],
            "location": "backend/src/routes/notary.js and backend/tests/notary.test.js",
            "code": """// backend/tests/notary.test.js:66
// Accepts invalid hash 'not-a-hash' and returns 201 Created instead of 400 Bad Request!""",
            "description": "`POST /api/notary/notarize` accepts arbitrary strings as file hashes and permits metadata exceeding 500 characters, returning HTTP 201 instead of rejecting invalid inputs with HTTP 400.",
            "impact": "Corrupted or fraudulent notarization records created in the database and on-chain.",
            "fix": [
                "Validate `fileHash` with regex: `/^[a-fA-F0-9]{64}$/`.",
                "Enforce metadata length bounds: `1 <= metadata.length <= 500`.",
                "Return standardized error payloads matching `tests/notary.test.js` expectations.",
                "Verify all test cases in `tests/notary.test.js` pass."
            ],
            "reference": "Digital Notarization & Cryptographic Proof Verification Standards."
        },
        {
            "id": 252,
            "category": "BACKEND",
            "title": "Token-Gated Route Guard Middleware with On-Chain Balance Attestation",
            "labels": ["backend", "auth", "tokens", "production-critical"],
            "location": "backend/src/routes/v1/tokenGatedAccess.js and backend/tests/tokenGatedAccess.test.js",
            "code": """// backend/tests/tokenGatedAccess.test.js:61
// POST /mint rejects missing recipient: Expected 400, Received 500 (Unhandled crash)""",
            "description": "Token-gated access routes crash with unhandled HTTP 500 exceptions when parameters (`recipient`, `tier`) are missing or invalid, rather than handling validation cleanly with HTTP 400.",
            "impact": "Server crashes, unhandled error leaks, and failing token-gated access workflows.",
            "fix": [
                "Implement Zod schema validation for all token-gated access routes.",
                "Return clean HTTP 400 responses with descriptive validation messages.",
                "Verify on-chain token balance attestations before granting route access.",
                "Verify `tests/tokenGatedAccess.test.js` passes all assertions."
            ],
            "reference": "Web3 Token-Gated Application Security Architectures."
        },
        {
            "id": 253,
            "category": "BACKEND",
            "title": "Warranty Claim State Machine REST API Route Reorganization",
            "labels": ["backend", "warranty", "routes", "production-critical"],
            "location": "backend/src/routes/warranty.js and backend/tests/warrantyManagement.test.js",
            "code": """// backend/tests/warrantyManagement.test.js:123
// GET /api/warranty/warranties/1/valid: Expected 200, Received 404 (Route not mounted)""",
            "description": "Warranty management endpoints fail with HTTP 404 and 400 errors because route paths are mounted inconsistently between `backend/src/routes/api.js` and `tests/warrantyManagement.test.js`.",
            "impact": "Complete breakdown of warranty management API routes in production.",
            "fix": [
                "Reconcile route mounting in `api.js` to mount `/api/warranty` consistently.",
                "Implement validation for `defaultWarrantySecs > 0` on product registration.",
                "Ensure `GET /warranties/:id/valid` and `POST /claims/:id/process` endpoints return expected status codes.",
                "Verify `tests/warrantyManagement.test.js` passes completely."
            ],
            "reference": "RESTful API Design Standards: Resource Nesting and URI Hierarchies."
        },
        {
            "id": 254,
            "category": "BACKEND",
            "title": "Contract ABI Parser Multi-Spec Backward Compatibility (v20 through v22)",
            "labels": ["backend", "soroban-spec", "abi", "production-critical"],
            "location": "backend/src/services/contractAbiParser.js and backend/tests/abiParser.test.js",
            "code": """// backend/src/services/contractAbiParser.js
// Only supports Soroban SDK v20 XDR spec types; crashes on v21/v22 extension variants""",
            "description": "The contract ABI parser only supports early Soroban XDR specification formats. Compiling contracts that use Soroban SDK v21 or v22 produces ABI parse failures, preventing the playground from generating function invocation forms.",
            "impact": "Users cannot interact with modern Soroban contracts through the playground UI.",
            "fix": [
                "Update `contractAbiParser.js` to support all `ScSpecEntry` variants from `@stellar/stellar-sdk` v12+.",
                "Support user-defined struct, enum, and error code specifications.",
                "Add fallback JSON-schema generation for custom types.",
                "Write test suite parsing ABIs from contracts built across SDK versions 20, 21, and 22."
            ],
            "reference": "Soroban Contract Specification (XDR ScSpec) Evolution Documentation."
        },
        {
            "id": 255,
            "category": "BACKEND",
            "title": "Compiler Dependency Hash Invalidation and Cache Graph Traversal",
            "labels": ["backend", "compiler", "cache", "production-critical"],
            "location": "backend/src/services/compiler/cacheService.js",
            "code": """// backend/src/services/compiler/cacheService.js:395
// Cache key only hashes primary lib.rs; changes to imported crates/modules are ignored!""",
            "description": "Compiler cache key generation hashes only the primary `src/lib.rs` file. Modifying helper modules (`storage.rs`, `types.rs`, `Cargo.toml`) results in false-positive cache hits that serve outdated WASM binaries.",
            "impact": "Developers deploy outdated contract builds after editing secondary project files.",
            "fix": [
                "Compute compiler cache keys using a Merkle tree of all project files and `Cargo.lock` dependencies.",
                "Include Rustc version, target architecture, and compilation flags in the cache key.",
                "Sanitize all database logging statements in `cacheService.js`.",
                "Add test suite verifying cache invalidation when non-root source files are modified."
            ],
            "reference": "Build Caching Systems: Merkle Tree Dependency Tracking (Bazel / Turbo)."
        },
        {
            "id": 256,
            "category": "BACKEND",
            "title": "Background Garbage Collector for Ephemeral Contract Compilation Directories",
            "labels": ["backend", "storage", "cleanup", "production-critical"],
            "location": "backend/src/cleanupWorker.js and backend/docs/temp_directory_garbage_collector.md",
            "code": """// backend/src/cleanupWorker.js:64
// Uses string interpolation in SQL and lacks recursive removal for locked temporary folders""",
            "description": "Contract compilation creates temporary project folders on disk (`/tmp/soroban-build-*`). When compilations fail or time out, temporary directories remain orphaned on disk, eventually exhausting inode capacity.",
            "impact": "Disk space and inode exhaustion, halting all contract compilations on the server.",
            "fix": [
                "Implement scheduled cron worker running every 15 minutes to delete compilation directories older than 1 hour.",
                "Use atomic file descriptor locking to prevent deleting actively compiling directories.",
                "Sanitize SQL queries in `cleanupWorker.js` to resolve ESLint warnings.",
                "Add unit tests validating disk cleanup and error resilience during locked file encounters."
            ],
            "reference": "POSIX File System Hygiene & Container Ephemeral Storage Management."
        },
        {
            "id": 257,
            "category": "BACKEND",
            "title": "Real-Time RPC Circuit Breaker with Automated Degraded State Routing",
            "labels": ["backend", "circuit-breaker", "resilience", "production-critical"],
            "location": "backend/src/services/circuitBreaker.js and backend/tests/circuitBreaker.test.js",
            "code": """// backend/src/services/circuitBreaker.js
// Circuit breaker tracks errors per-process; sibling cluster processes do not trip together""",
            "description": "Circuit breakers for external RPC calls are stored in local process memory. When an upstream RPC node fails, each worker process must independently fail 5 times before tripping, prolonging failure cascades.",
            "impact": "Elevated error rates and sluggish failover during upstream provider degradation.",
            "fix": [
                "Share circuit breaker state (`CLOSED`, `OPEN`, `HALF_OPEN`) across all workers via Redis.",
                "Trip the circuit globally when aggregate error rate exceeds 50% over a 30-second sliding window.",
                "Route non-critical read calls to fallback read-only cached replicas when circuit is open.",
                "Add test suite testing circuit transition from Open to Half-Open to Closed."
            ],
            "reference": "Martin Fowler: Circuit Breaker Pattern & Netflix Hystrix Principles."
        },
        {
            "id": 258,
            "category": "BACKEND",
            "title": "Envelope Encryption Engine for User Credentials and Secrets at Rest",
            "labels": ["backend", "security", "encryption", "production-critical"],
            "location": "backend/src/services/encryptionService.js",
            "code": """// backend/src/services/encryptionService.js
// Uses static single AES key hardcoded in environment variable for all users and projects""",
            "description": "Sensitive credentials (private keys, API tokens, webhook secrets) are encrypted using a single static key. Compromise of the server environment variable compromises all encrypted user secrets globally.",
            "impact": "High-risk data breach vulnerability compromising user secrets across all tenants.",
            "fix": [
                "Implement Envelope Encryption: encrypt each secret with a unique Data Encryption Key (DEK).",
                "Encrypt DEKs with a Key Encryption Key (KEK) managed by AWS KMS, GCP KMS, or HashiCorp Vault.",
                "Enforce AES-256-GCM authenticated encryption with unique initialization vectors (IVs).",
                "Write automated key rotation verification tests."
            ],
            "reference": "NIST SP 800-57: Recommendation for Key Management & Envelope Encryption."
        },
        {
            "id": 259,
            "category": "BACKEND",
            "title": "Test Suite Self-Mocking Antipattern Remediation in Synthetic Assets Unit Tests",
            "labels": ["backend", "testing", "quality", "production-critical", "launch-gate"],
            "location": "backend/tests/syntheticAssets.unit.test.js:5-27",
            "code": """// backend/tests/syntheticAssets.unit.test.js:5
jest.mock('../src/services/syntheticAssetsService.js', () => ({
  syntheticAssetsService: { registerAsset: jest.fn(), ... }
})); // Unit test mocks the very service it is supposed to test!""",
            "description": "`tests/syntheticAssets.unit.test.js` mocks `syntheticAssetsService` with empty `jest.fn()` functions returning `undefined`. The tests then assert `expect(result.success).toBe(true)`, failing across 10 test suites because the service is mocking itself.",
            "impact": "False test failures, zero actual unit test coverage for the synthetic assets service, and broken CI pipelines.",
            "fix": [
                "Remove `jest.mock('../src/services/syntheticAssetsService.js')` from the test suite.",
                "Mock only external dependencies (`databaseService`, `redisService`, `invokeService`, `logger`).",
                "Instantiate the actual `SyntheticAssetsService` class under test.",
                "Run `npm test tests/syntheticAssets.unit.test.js` and verify all tests pass."
            ],
            "reference": "Testing Best Practices: SUT (System Under Test) Isolation and Mock Boundaries."
        },
        {
            "id": 260,
            "category": "BACKEND",
            "title": "Unified Application Error Handling Pipeline with Sensitive Stack Redaction",
            "labels": ["backend", "error-handling", "security", "production-critical", "launch-gate"],
            "location": "backend/src/middleware/errorHandler.js and backend/src/server.js",
            "code": """// backend/src/middleware/errorHandler.js:77
console.error(`ALERT [${alert.severity.toUpperCase()}]: ${type}`, alert);
// Prints raw database connection strings and sensitive queries into server stdout!""",
            "description": "Global error handling middleware outputs unredacted error objects containing database connection parameters, SQL queries, and internal file paths directly to stdout and client HTTP responses in production mode.",
            "impact": "Information disclosure vulnerability exposing internal server architecture and credentials to attackers.",
            "fix": [
                "Redact sensitive fields (`password`, `secret`, `token`, `connectionString`) from all logs and alerts.",
                "Never expose raw stack traces to clients when `NODE_ENV === 'production'`.",
                "Return standardized error responses containing unique `traceId` for customer support correlation.",
                "Add test suite verifying zero credential leakage in error payloads."
            ],
            "reference": "OWASP Information Exposure Through Error Messages (CWE-209)."
        }
    ]

def get_frontend_issues():
    return [
        {
            "id": 261,
            "category": "FRONTEND",
            "title": "Next.js Dual Configuration Unification and Redundant Config Deprecation",
            "labels": ["frontend", "nextjs", "build", "production-critical", "launch-gate"],
            "location": "frontend/next.config.js, frontend/next.config.ts, frontend/next.config.cdn.js",
            "code": """// frontend/ directory contains both:
// frontend/next.config.js (loaded by default)
// frontend/next.config.ts (ignored silently, creating configuration drift)""",
            "description": "The frontend root contains both `next.config.js` and `next.config.ts`. Next.js executes `next.config.js` and silently ignores `next.config.ts`. Developers modifying TypeScript configuration see no effect, creating dangerous configuration drift.",
            "impact": "Silent configuration drift, broken CDN asset routing, and unapplied Webpack security settings.",
            "fix": [
                "Consolidate all Next.js settings into a single authoritative `next.config.ts`.",
                "Delete redundant `next.config.js` and `next.config.cdn.js`.",
                "Verify headers, rewrites, and Webpack fallbacks compile cleanly in `next.config.ts`.",
                "Run `npm run build` to confirm clean single-configuration build execution."
            ],
            "reference": "Next.js Configuration Documentation: TypeScript Configuration Files."
        },
        {
            "id": 262,
            "category": "FRONTEND",
            "title": "Migration of Next.js 16 Deprecated Middleware to Proxy Server Convention",
            "labels": ["frontend", "nextjs", "routing", "security", "production-critical", "launch-gate"],
            "location": "frontend/src/middleware.ts",
            "code": """// frontend/src/middleware.ts
// Next.js 16 build warning:
// ⚠ The \"middleware\" file convention is deprecated. Please use \"proxy\" instead.
// Run: npx @next/codemod@canary middleware-to-proxy .""",
            "description": "Next.js 16 deprecates the `src/middleware.ts` convention in favor of proxy configuration. Furthermore, `middleware.ts` triggers Edge runtime warnings for invoking Node-specific APIs (`process.cwd`).",
            "impact": "Future Next.js patch updates will drop middleware support, breaking security headers and authentication routing.",
            "fix": [
                "Run the official Next.js 16 codemod: `npx @next/codemod@canary middleware-to-proxy .`.",
                "Migrate edge-incompatible Node APIs to standard Web APIs (`crypto.getRandomValues`).",
                "Ensure CSP nonce generation functions reliably under the new proxy architecture.",
                "Verify `npm run build` succeeds without middleware deprecation warnings."
            ],
            "reference": "Next.js 16 Release Notes: Middleware to Proxy Architecture."
        },
        {
            "id": 263,
            "category": "FRONTEND",
            "title": "Isolation and Exclusion of Node Native C++ Addons from Client Browser Bundles",
            "labels": ["frontend", "webpack", "performance", "security", "production-critical", "launch-gate"],
            "location": "frontend/src/components/XdrDecoderInspector.tsx and frontend/src/components/providers/WalletProvider.tsx",
            "code": """// Webpack build warning:
// Critical dependency: require function is used in a way in which dependencies cannot be statically extracted
// sodium-native/index.js -> @stellar/stellar-base/lib/signing.js -> XdrDecoderInspector.tsx""",
            "description": "Client components import `@stellar/stellar-sdk` and `@creit.tech/stellar-wallets-kit` in ways that bundle Node.js C++ native addon loaders (`sodium-native`, `require-addon`) into client-side JavaScript chunks.",
            "impact": "Bloated JavaScript bundle sizes (+450KB), Webpack critical dependency warnings, and runtime errors in browser environments lacking Node runtime primitives.",
            "fix": [
                "Configure Webpack fallback in `next.config.ts`: `config.resolve.fallback = { 'sodium-native': false, 'require-addon': false, fs: false, path: false };`.",
                "Use `@stellar/stellar-base/lib/browser` entrypoints for browser-safe cryptography.",
                "Lazy-load heavy XDR decoding modules using `next/dynamic` with `ssr: false`.",
                "Verify zero Webpack critical dependency warnings during `npm run build`."
            ],
            "reference": "Webpack 5 Node.js Polyfill Migration & Stellar SDK Browser Usage."
        },
        {
            "id": 264,
            "category": "FRONTEND",
            "title": "Monaco Editor Language Server Protocol (LSP) Web Worker with Rust Analyzer WASM",
            "labels": ["frontend", "monaco", "wasm", "ide", "production-critical"],
            "location": "frontend/src/components/Editor.tsx and frontend/src/workers/",
            "code": """// frontend/src/components/Editor.tsx
// Monaco editor runs syntax highlighting via basic regex; lacks real-time Rust compiler diagnostics!""",
            "description": "The Monaco editor currently relies on static Monarch tokenizer regex definitions for Rust. It provides no real-time type checking, auto-completion for Soroban SDK macros (`#[contractimpl]`), or live compiler diagnostics.",
            "impact": "Poor developer experience; syntax errors and type mismatches are only discovered after waiting for backend compilation.",
            "fix": [
                "Integrate `rust-analyzer` compiled to WebAssembly inside a dedicated Web Worker.",
                "Connect Monaco to the language worker using `monaco-languageclient` over in-memory MessagePorts.",
                "Provide real-time inline diagnostic squiggles for Soroban types (`Address`, `Env`, `Symbol`).",
                "Ensure worker memory footprint is capped at 128MB with automatic garbage collection."
            ],
            "reference": "Rust Analyzer WebAssembly Architecture & Monaco Language Client Specification."
        },
        {
            "id": 265,
            "category": "FRONTEND",
            "title": "Stellar Wallets Kit Finite State Machine Hardening and Reconnection Resiliency",
            "labels": ["frontend", "wallets", "stellar", "web3", "production-critical"],
            "location": "frontend/src/components/providers/WalletProvider.tsx and frontend/src/lib/wallets/",
            "code": """// frontend/src/components/providers/WalletProvider.tsx:635
setError(walletErrorMessage(err, \"Wallet discovery failed\"));
// Unwrapped state updates in unmounted components trigger React 19 act() warnings and connection deadlocks!""",
            "description": "Wallet connection lifecycle lacks a formal finite state machine. Switching between Freighter, xBull, Albedo, and Ledger leaves orphaned listeners, unhandled promise rejections, and stale session states.",
            "impact": "Users become locked in broken wallet connection states, unable to sign transactions or switch accounts without clearing browser cache.",
            "fix": [
                "Implement a deterministic finite state machine (`DISCONNECTED -> CONNECTING -> CONNECTED -> SIGNING -> ERROR`).",
                "Add mounted lifecycle guards preventing state dispatch after unmount.",
                "Implement auto-reconnect with session cache validation on page refresh.",
                "Add automated tests covering hardware wallet (Ledger WebHID) timeout and user-rejection flows."
            ],
            "reference": "Stellar Wallets Kit Documentation & Web3 React State Machine Principles."
        },
        {
            "id": 266,
            "category": "FRONTEND",
            "title": "In-Browser WASM Optimizer Worker (wasm-opt) with Bytecode Memory Profiler",
            "labels": ["frontend", "wasm", "optimizer", "production-critical"],
            "location": "frontend/src/workers/wasmOpt.worker.ts and frontend/src/components/Optimizer/WasmOptConfig.tsx",
            "code": """// frontend/src/workers/wasmOpt.worker.ts
// Executes binaryen wasm-opt in main thread on large binaries, freezing UI during compilation!""",
            "description": "The WASM optimization pipeline (`wasm-opt`) runs CPU-intensive binary optimization passes (`-Oz`, dead code elimination) without yielding to the browser event loop, freezing the browser UI for 5-10 seconds.",
            "impact": "Browser UI thread freezes (Interaction to Next Paint > 2,000ms), triggering browser 'Page Unresponsive' warnings.",
            "fix": [
                "Offload all `wasm-opt` binaryen transformations to a dedicated background Web Worker.",
                "Stream optimization progress percentage updates to the main thread.",
                "Visualize bytecode section sizes (code, data, types) before and after optimization.",
                "Add automated unit tests verifying 20%+ size reduction on sample contract binaries."
            ],
            "reference": "Binaryen (WebAssembly Compiler Toolchain) & Web Worker Threading Best Practices."
        },
        {
            "id": 267,
            "category": "FRONTEND",
            "title": "Offline-First Synchronization Engine with IndexedDB Delta Queue and Reconciliation",
            "labels": ["frontend", "offline", "indexeddb", "pwa", "production-critical"],
            "location": "frontend/src/lib/offline/engine.ts and frontend/src/components/providers/OfflineProvider.tsx",
            "code": """// frontend/src/lib/offline/engine.ts:116
for (const listener of listeners) listener(state);
// React 19 act() warning: un-batched state updates dispatched outside test act() wrappers""",
            "description": "Offline synchronization relies on volatile in-memory queues. If the user closes their laptop or loses network connectivity while drafting contracts, uncommitted changes are lost upon page reload.",
            "impact": "Permanent loss of uncompiled smart contract code and project changes during network interruptions.",
            "fix": [
                "Persist offline mutation queue to IndexedDB using `idb` with ACID transaction guarantees.",
                "Implement exponential backoff synchronization when network transitions from offline to online.",
                "Resolve concurrent edit conflicts using three-way merge reconciliation.",
                "Wrap all offline engine event emitters in React 19 batched state updates."
            ],
            "reference": "Offline First Web Application Architecture & IndexedDB Storage Standards."
        },
        {
            "id": 268,
            "category": "FRONTEND",
            "title": "Real-Time Transaction Call Graph Directed Acyclic Graph (DAG) Visualization",
            "labels": ["frontend", "visualization", "reactflow", "dag", "production-critical"],
            "location": "frontend/src/components/TransactionCallGraph.tsx and frontend/src/components/DeEx/",
            "code": """// frontend/src/components/TransactionCallGraph.tsx
// Renders complex multi-contract cross calls using un-memoized ReactFlow nodes, lagging at >15 nodes""",
            "description": "Transaction call graph visualizer re-renders the entire graph on every simulated ledger tick without node virtualization or layout memoization, dropping framerates below 15 FPS on complex transactions.",
            "impact": "Sluggish UI and browser tab crashes when inspecting multi-contract call sequences.",
            "fix": [
                "Implement custom memoized ReactFlow nodes with Dagre layout computing in a Web Worker.",
                "Virtualize off-screen graph nodes to preserve DOM performance.",
                "Highlight gas consumption hot-spots with color-coded call edges.",
                "Add performance tests asserting 60 FPS rendering with 50+ interconnected contract nodes."
            ],
            "reference": "ReactFlow Performance Optimization & Directed Acyclic Graph Visualization."
        },
        {
            "id": 269,
            "category": "FRONTEND",
            "title": "WebAuthn Passkey Biometric Signing Workflow for Native Soroban Smart Accounts",
            "labels": ["frontend", "passkeys", "webauthn", "security", "production-critical"],
            "location": "frontend/src/lib/wallets/PasskeyAdapter.ts and frontend/src/components/Auth/",
            "code": """// frontend/src/lib/wallets/PasskeyAdapter.ts
// Generates WebAuthn credentials without validating authenticatorData flags or challenge formatting""",
            "description": "Passkey authentication adapter does not validate FIDO2 `authenticatorData` flags (User Presence, User Verification) or format secp256r1 ECDSA signatures to IEEE P1363 format required by Soroban smart accounts.",
            "impact": "Users cannot sign on-chain transactions using TouchID / FaceID passkeys on mobile or desktop browsers.",
            "fix": [
                "Format WebAuthn signature output into IEEE P1363 (R || S 64-byte format) required by Soroban.",
                "Extract and encode `clientDataJSON` and `authenticatorData` into XDR bytes.",
                "Integrate with `contracts/account-abstraction` for seamless on-chain verification.",
                "Add test suite verifying TouchID and FaceID credential registration and signing handshakes."
            ],
            "reference": "W3C Web Authentication (WebAuthn) Level 3 & Passkey Standards."
        },
        {
            "id": 270,
            "category": "FRONTEND",
            "title": "Real-Time Contract Event Stream Dashboard with Topic Filtering and XDR Decoding",
            "labels": ["frontend", "events", "xdr", "streaming", "production-critical"],
            "location": "frontend/src/components/EventsPanel.tsx and frontend/src/workers/eventStream.worker.ts",
            "code": """// frontend/src/workers/eventStream.worker.ts:88
// Decoder variable unassigned; events parsed on main thread instead of worker!""",
            "description": "Contract events streamed via WebSocket are decoded from base64 XDR on the main JavaScript thread instead of using the background worker, causing UI frame drops during high-volume contract event emissions.",
            "impact": "Main thread stuttering and dropped frames during active contract testing or load generation.",
            "fix": [
                "Offload all base64 XDR event topic and data decoding to `eventStream.worker.ts`.",
                "Implement client-side event filtering by contract ID, event topic symbol, and ledger sequence.",
                "Virtualize event log table using `react-window` to handle 10,000+ events smoothly.",
                "Add automated test validating sub-5ms event render latency."
            ],
            "reference": "High-Throughput Streaming Data Visualization in Modern React."
        },
        {
            "id": 271,
            "category": "FRONTEND",
            "title": "Interactive Soroban XDR Disassembler and Hex Inspector with AST Visualization",
            "labels": ["frontend", "xdr", "stellar", "developer-experience", "production-critical"],
            "location": "frontend/src/components/XdrDecoderInspector.tsx and frontend/src/app/xdr-decoder/page.tsx",
            "code": """// frontend/src/components/XdrDecoderInspector.tsx
// Renders raw JSON tree without interactive collapsible nodes or byte-offset highlighting""",
            "description": "The XDR decoder page displays raw deserialized JSON structures without interactive field inspection, byte-offset hex highlighting, or type annotation tooltips.",
            "impact": "Developers struggle to debug binary transaction envelopes and contract call arguments.",
            "fix": [
                "Implement interactive collapsible XDR AST tree view with copyable field values.",
                "Provide dual-pane hex dump view with bidirectional hover highlighting between hex bytes and decoded fields.",
                "Support all Soroban XDR data structures: `TransactionEnvelope`, `ScVal`, `LedgerEntryData`, `DiagnosticEvent`.",
                "Add automated tests verifying accurate decoding of complex contract invocation envelopes."
            ],
            "reference": "Stellar Laboratory XDR Inspector & RFC 4506 External Data Representation."
        },
        {
            "id": 272,
            "category": "FRONTEND",
            "title": "WCAG 2.1 AAA Accessibility Overhaul with Focus Trapping and Screen Reader Live Regions",
            "labels": ["frontend", "accessibility", "a11y", "wcag", "production-critical", "launch-gate"],
            "location": "frontend/src/accessibility/ and frontend/src/components/SpotlightModal.tsx",
            "code": """// frontend/src/components/SpotlightModal.tsx
// Modal does not trap keyboard focus; pressing Tab escapes into background DOM!""",
            "description": "Modal dialogs (Spotlight palette, deployment wizard, wallet selector) do not trap keyboard focus, lack `aria-modal=\"true\"`, and fail to announce status updates via `aria-live` regions, violating accessibility standards.",
            "impact": "Inability for visually impaired developers relying on screen readers or keyboard-only navigation to use the IDE.",
            "fix": [
                "Implement strict keyboard focus trapping (`focus-trap-react`) in all modal overlays.",
                "Add `aria-live=\"polite\"` regions for compilation status and deployment progress announcements.",
                "Verify 100% of color contrasts meet WCAG AAA requirements (7:1 contrast ratio) in both light and dark modes.",
                "Run automated Playwright accessibility audit tests (`@axe-core/playwright`) with zero violations."
            ],
            "reference": "W3C Web Content Accessibility Guidelines (WCAG) 2.1 AAA Compliance."
        },
        {
            "id": 273,
            "category": "FRONTEND",
            "title": "Core Web Vitals Budget Enforcement and Dynamic Code Chunk Splitting",
            "labels": ["frontend", "performance", "web-vitals", "production-critical"],
            "location": "frontend/src/lib/webVitals.ts and frontend/src/app/layout.tsx",
            "code": """// frontend/src/lib/webVitals.ts
// Initial JavaScript bundle exceeds 1.8MB, resulting in Largest Contentful Paint (LCP) > 4.2s""",
            "description": "The root application bundle bundles Monaco Editor, ReactFlow, Chart.js, and Stellar SDK into the initial page load, resulting in poor Core Web Vitals (LCP > 4.0s, INP > 350ms).",
            "impact": "Degraded search ranking, high bounce rate, and sluggish performance on low-bandwidth mobile connections.",
            "fix": [
                "Dynamically import heavy components (`MonacoEditor`, `ReactFlow`, `Chart.js`) via `next/dynamic`.",
                "Configure Webpack splitChunks optimization for `@stellar/stellar-sdk` and `@creit.tech/stellar-wallets-kit`.",
                "Enforce performance budgets in CI: Maximum initial JavaScript bundle < 200KB gzipped.",
                "Verify LCP < 1.8s and INP < 100ms in Lighthouse audit benchmarks."
            ],
            "reference": "Google Core Web Vitals Guide: Optimizing LCP, INP, and CLS."
        },
        {
            "id": 274,
            "category": "FRONTEND",
            "title": "Multi-File Project Workspace Tree with Virtualized Drag-and-Drop Reordering",
            "labels": ["frontend", "workspace", "file-tree", "production-critical"],
            "location": "frontend/src/components/FileTree.tsx",
            "code": """// frontend/src/components/FileTree.tsx
// Renders file nodes recursively without DOM virtualization, slowing down projects with >50 files""",
            "description": "File tree explorer renders nested DOM elements recursively without virtualization, causing perceptible UI input latency when expanding or navigating large multi-contract projects.",
            "impact": "Unresponsive UI when managing multi-contract repositories with large directory structures.",
            "fix": [
                "Flatten directory hierarchies into a virtualized list using `react-window`.",
                "Implement accessible drag-and-drop file reordering and folder nesting with keyboard support.",
                "Add inline file creation, renaming, and deletion with instant optimistic state updates.",
                "Write unit tests verifying file tree selection, expansion, and key navigation."
            ],
            "reference": "VSCode File Explorer Architecture & Virtualized Tree Best Practices."
        },
        {
            "id": 275,
            "category": "FRONTEND",
            "title": "Smart Contract Invocation Form Auto-Generation from Wasm ABI Metadata",
            "labels": ["frontend", "soroban", "forms", "ui", "production-critical"],
            "location": "frontend/src/utils/contractAbi.ts and frontend/src/components/ContractInvocationForm.tsx",
            "code": """// frontend/src/utils/contractAbi.ts
// Missing parser support for complex Soroban tuples, vectors of structs, and optional parameters""",
            "description": "The contract interaction panel fails to generate input fields for complex Soroban data types (nested structs, vectors of addresses, maps, optionals), forcing developers to construct raw XDR manually.",
            "impact": "Developers cannot test complex contract functions directly from the playground UI.",
            "fix": [
                "Auto-generate dynamic, strongly typed input forms from parsed contract `ScSpecEntry` definitions.",
                "Provide validation badges and format guidance for Stellar addresses, Stroop amounts, and hex bytes.",
                "Support dynamic addition/removal of items in Vector and Map inputs.",
                "Add automated tests verifying form generation and ScVal serialization for all standard Soroban types."
            ],
            "reference": "JSON Schema Form Generation & Soroban Type Specifications."
        },
        {
            "id": 276,
            "category": "FRONTEND",
            "title": "Real-Time Gas and Resource Footprint Forecaster with Soroban Fee Slider",
            "labels": ["frontend", "gas", "simulation", "production-critical"],
            "location": "frontend/src/components/Metrics/GasForecastBanner.tsx",
            "code": """// frontend/src/components/Metrics/GasForecastBanner.tsx
// Displays static gas estimates without querying network base fee percentiles or surge congestion""",
            "description": "Gas estimator displays static gas fee assumptions rather than querying live Horizon fee statistics (`/fee_stats`) and pre-flight simulation resource footprints, leading to underpriced transactions during network congestion.",
            "impact": "Transactions fail with `tx_insufficient_fee` errors on congested public networks.",
            "fix": [
                "Fetch live fee percentiles (P50, P75, P90) from Stellar Horizon fee statistics endpoint.",
                "Integrate simulation pre-flight CPU instructions and memory byte limits into the fee calculation.",
                "Provide an interactive fee slider allowing users to toggle between Low, Normal, and Priority fees.",
                "Add unit tests verifying accurate fee computation across varying network surge conditions."
            ],
            "reference": "Stellar Horizon Fee Statistics API & Dynamic Fee Optimization."
        },
        {
            "id": 277,
            "category": "FRONTEND",
            "title": "Multi-Tab Code Editor State Preservation with LocalStorage Emergency Dump",
            "labels": ["frontend", "editor", "monaco", "production-critical"],
            "location": "frontend/src/components/EditorTabs.tsx and frontend/src/state/workspaceStore.ts",
            "code": """// frontend/src/components/EditorTabs.tsx
// Switching tabs unmounts Monaco model, resetting undo/redo history and cursor positions!""",
            "description": "Switching active file tabs destroys the underlying Monaco editor model rather than caching models in memory, wiping out undo/redo history stacks and resetting scroll coordinates.",
            "impact": "Frustrating developer experience; loss of local edit history and navigation context when switching files.",
            "fix": [
                "Maintain persistent in-memory `monaco.editor.ITextModel` instances across open tabs.",
                "Preserve cursor position, active selections, and scroll offsets when toggling tabs.",
                "Debounce periodic emergency snapshots of all unsaved buffers to `localStorage`.",
                "Add test suite verifying undo/redo stack persistence across tab navigation."
            ],
            "reference": "Monaco Editor Multi-Model State Management Architecture."
        },
        {
            "id": 278,
            "category": "FRONTEND",
            "title": "Git Repository Integration with In-Browser Micro-Git and Pull Request Creator",
            "labels": ["frontend", "git", "github", "production-critical"],
            "location": "frontend/src/lib/git/repository.ts and frontend/src/components/GitIntegrationModal.tsx",
            "code": """// frontend/src/lib/git/repository.ts
// In-browser git implementation lacks merge conflict detection or commit signature headers""",
            "description": "In-browser Git integration directly overwrites remote GitHub branches without verifying parent commit SHAs or supporting branch branching workflows.",
            "impact": "Accidental overwriting of remote repository commits and corrupted GitHub branch histories.",
            "fix": [
                "Implement optimistic concurrency checks verifying remote branch HEAD before pushing commits.",
                "Support creating new feature branches and automated GitHub Pull Requests via Octokit API.",
                "Provide visual diff review before committing changes.",
                "Add test suite verifying branch creation, commit chaining, and pull request generation."
            ],
            "reference": "GitHub REST API v3: Git Database & Branch Management."
        },
        {
            "id": 279,
            "category": "FRONTEND",
            "title": "Real-Time Collaborative Workspace with Yjs CRDT and Cursor Awareness",
            "labels": ["frontend", "collaboration", "crdt", "webrtc", "production-critical"],
            "location": "frontend/src/collaboration/yjsProvider.ts and frontend/src/components/CollaboratorsOverlay.tsx",
            "code": """// frontend/src/collaboration/yjsProvider.ts
// WebSocket reconnection drops user cursor presence and triggers duplicated editor bindings""",
            "description": "Collaborative editing binds Yjs to Monaco editor without handling WebSocket reconnection re-binding, producing duplicate text insertions and orphaned user cursors after network blips.",
            "impact": "Editor text duplication and ghost cursors during collaborative pair-programming sessions.",
            "fix": [
                "Implement clean teardown and re-binding of `MonacoBinding` upon provider reconnection.",
                "Track user presence with colored name tags and active cursor position indicators.",
                "Support peer-to-peer WebRTC fallback when centralized WebSocket server is unreachable.",
                "Add tests testing concurrent edits from 3 simulated peer sessions."
            ],
            "reference": "Yjs Monaco Binding & Awareness Protocol Architecture."
        },
        {
            "id": 280,
            "category": "FRONTEND",
            "title": "Responsive Mobile IDE Layout with Virtual Mobile Keyboard Optimization",
            "labels": ["frontend", "mobile", "responsive", "ux", "production-critical"],
            "location": "frontend/src/components/mobileEditorControls.ts and frontend/src/components/ResponsiveNav.tsx",
            "code": """// frontend/src/components/ResponsiveNav.tsx:12
// Warning: Component definition is missing display name; layout breaks below 768px viewport width""",
            "description": "The IDE layout assumes desktop screen resolutions (>1024px). Opening the editor on mobile devices obscures code behind the virtual soft keyboard and overflows navigation sidebars.",
            "impact": "Inability for developers on tablets or mobile devices to review, edit, or deploy contracts.",
            "fix": [
                "Implement responsive drawer navigation collapsing sidebars into bottom sheets on mobile viewports.",
                "Use CSS `dvh` (dynamic viewport height) units to adjust layout when mobile virtual keyboards appear.",
                "Provide a quick-access mobile toolbar for essential coding symbols (`{`, `}`, `(`, `)`, `;`, `&`).",
                "Verify responsive mobile layout passes Playwright mobile viewport tests."
            ],
            "reference": "Mobile Web Application Design & Viewport Height Standardization."
        },
        {
            "id": 281,
            "category": "FRONTEND",
            "title": "Interactive Automated Test Runner with Inline Code Coverage and Assertion Badges",
            "labels": ["frontend", "testing", "coverage", "ide", "production-critical"],
            "location": "frontend/src/components/TestRunnerPanel.tsx",
            "code": """// frontend/src/components/TestRunnerPanel.tsx
// Parses test outputs as raw strings; lacks structured test case breakdown or line coverage mapping""",
            "description": "Contract test execution prints raw terminal stdout instead of parsing structured test results, leaving developers without visual pass/fail badges or line-level test coverage indicators.",
            "impact": "Difficult debugging of failing contract unit tests during local development.",
            "fix": [
                "Parse `cargo test` JSON message streams into structured test suite cards.",
                "Display inline pass/fail gutter badges in Monaco editor matching test line numbers.",
                "Map code coverage percentages to editor line highlights using lcov/llvm-cov output.",
                "Add test suite verifying test runner parsing of passes, panics, and assertion failures."
            ],
            "reference": "Test Anything Protocol (TAP) & Monaco Editor Line Decoration APIs."
        },
        {
            "id": 282,
            "category": "FRONTEND",
            "title": "Zero-FOUC Theme Engine with CSS Variable Bootstrap and High-Contrast Accessibility",
            "labels": ["frontend", "theme", "css", "accessibility", "production-critical"],
            "location": "frontend/src/state/themeStore.ts and frontend/src/theme/themeEngine.test.js",
            "code": """// frontend/src/state/themeStore.ts
// Theme is applied via client-side useEffect; triggers Flash of Unstyled Content (FOUC) on load!""",
            "description": "Theme selection (Dark, Light, High Contrast) initializes in a client-side React `useEffect`. When loading in dark mode, the browser flashes pure white background before switching to dark.",
            "impact": "Flash of Unstyled Content (FOUC) causing eye strain and degraded user perception of quality.",
            "fix": [
                "Inject a synchronous blocking theme bootstrap script in document `<head>` prior to first paint.",
                "Bind all component colors to semantic CSS custom properties (`--bg-primary`, `--text-primary`).",
                "Provide an official WCAG AAA High-Contrast theme for low-vision accessibility.",
                "Verify zero visual flash during automated page load tests."
            ],
            "reference": "CSS Custom Properties & Zero-FOUC Dark Mode Implementation Guide."
        },
        {
            "id": 283,
            "category": "FRONTEND",
            "title": "Global Spotlight Command Palette (Cmd+K) with Fuzzy Action and File Navigation",
            "labels": ["frontend", "command-palette", "keyboard", "ux", "production-critical"],
            "location": "frontend/src/components/SpotlightModal.tsx and frontend/src/components/commandPalette.test.tsx",
            "code": """// frontend/src/components/SpotlightModal.tsx:306
// 'findRow' is assigned a value but never used; fuzzy matching algorithm lags on >1,000 project files""",
            "description": "Command palette fuzzy search executes un-memoized linear scans over command actions and project files, causing noticeable input lag on every keystroke in large projects.",
            "impact": "Sluggish keyboard navigation (Cmd+K) that interrupts developer workflow.",
            "fix": [
                "Implement fast fuzzy search using `fzf-for-js` or pre-indexed Trie data structures.",
                "Support keyboard navigation shortcuts: `Tab` for action preview, `Enter` for execution.",
                "Include recent files, contract deployment actions, and documentation quick-links in search index.",
                "Verify `commandPalette.test.tsx` passes with sub-10ms search query response times."
            ],
            "reference": "Command Palette UX Design Patterns (VSCode / Raycast / Sublime Text)."
        },
        {
            "id": 284,
            "category": "FRONTEND",
            "title": "Orderbook Depth Chart with Dynamic Pan-Zoom and Order Placement Crosshair",
            "labels": ["frontend", "defi", "orderbook", "charts", "production-critical"],
            "location": "frontend/src/components/DeEx/OrderbookDepthChart.tsx",
            "code": """// frontend/src/components/DeEx/OrderbookDepthChart.tsx
// Redraws HTML5 canvas without requestAnimationFrame throttling, consuming 100% CPU on laptop GPUs""",
            "description": "Orderbook depth chart renders bid/ask cumulative volumes on HTML5 Canvas without `requestAnimationFrame` debouncing or device pixel ratio scaling, causing blurry lines and battery drain.",
            "impact": "High CPU/GPU utilization, battery drain on client laptops, and blurry charts on Retina displays.",
            "fix": [
                "Throttle canvas re-renders to 60 FPS using `requestAnimationFrame` and `ResizeObserver`.",
                "Scale canvas coordinates by `window.devicePixelRatio` for crystal-clear Retina rendering.",
                "Implement interactive hover crosshair displaying exact price, cumulative volume, and depth percentiles.",
                "Add automated tests verifying chart rendering and pan-zoom interactions."
            ],
            "reference": "Financial Charting: High-Performance Canvas Rendering Architectures."
        },
        {
            "id": 285,
            "category": "FRONTEND",
            "title": "Liquidity Pool APY and Yield Curve Simulator with Interactive Sliders",
            "labels": ["frontend", "defi", "amm", "yield", "production-critical"],
            "location": "frontend/src/components/yieldCurveMath.test.ts and frontend/src/components/YieldSimulator.tsx",
            "code": """// frontend/src/components/yieldCurveMath.test.ts
// Math module lacks impermanent loss calculation formula for concentrated liquidity ranges""",
            "description": "Yield curve simulator only models standard constant product pools ($x \\cdot y = k$). It lacks formulas for concentrated liquidity ranges, giving liquidity providers inaccurate APY and impermanent loss forecasts.",
            "impact": "Liquidity providers make poorly informed deposit decisions due to inaccurate profitability models.",
            "fix": [
                "Implement concentrated liquidity fee APR and impermanent loss formulas in `yieldCurveMath.ts`.",
                "Provide interactive sliders for price range bounds, trading volume, and swap fee tier.",
                "Visualize historical vs projected returns with interactive Chart.js line charts.",
                "Verify `yieldCurveMath.test.ts` passes with high mathematical precision."
            ],
            "reference": "Uniswap v3 Impermanent Loss Mathematics & APR Calculations."
        },
        {
            "id": 286,
            "category": "FRONTEND",
            "title": "Governance Proposal Impact Visualizer with Quorum Percentage Gauge",
            "labels": ["frontend", "governance", "dao", "data-viz", "production-critical"],
            "location": "frontend/src/components/ProposalImpactVisualizer.tsx",
            "code": """// frontend/src/components/ProposalImpactVisualizer.test.tsx:5
// INITIAL_GOVERNANCE_PROPOSALS is defined but never used; visualizer lacks live vote stream updates""",
            "description": "Governance visualizer displays static proposal mock data without connecting to live contract event streams or displaying real-time voting quorum completion gauges.",
            "impact": "DAO members cannot see live vote tallies or determine whether proposals meet quorum thresholds.",
            "fix": [
                "Connect visualizer to live Soroban contract event subscriptions.",
                "Implement SVG circular gauge displaying current votes relative to minimum quorum floor.",
                "Display simulated treasury balance impact if proposal passes.",
                "Add unit tests validating quorum percentage calculations and visual state updates."
            ],
            "reference": "Decentralized Governance UI/UX Standards (Tally / Snapshot)."
        },
        {
            "id": 287,
            "category": "FRONTEND",
            "title": "Synthetic Assets Mint and Burn Position Health Factor Radar Chart",
            "labels": ["frontend", "defi", "synthetics", "charts", "production-critical"],
            "location": "frontend/src/components/SyntheticPositionRadar.tsx and frontend/src/app/synthetic-assets/page.tsx",
            "code": """// frontend/src/app/synthetic-assets/page.tsx
// Lacks visual liquidation warning threshold; users cannot see proximity to liquidation margin""",
            "description": "Synthetic assets interface displays raw numeric collateral ratios without visual risk indicators or stress-testing sliders showing how collateral price drops affect position health.",
            "impact": "Users suffer unexpected liquidations because they cannot easily gauge position liquidation risks.",
            "fix": [
                "Implement an interactive multi-axis radar chart displaying collateralization, debt, and volatility risk.",
                "Provide color-coded health factor badges (Green: Safe, Amber: Warning, Red: Danger).",
                "Include a simulated price shock slider showing instant liquidation thresholds.",
                "Add test suite verifying chart color transitions as health factor approaches 1.0."
            ],
            "reference": "DeFi Risk Dashboards: Health Factor & Collateralization Visualization."
        },
        {
            "id": 288,
            "category": "FRONTEND",
            "title": "Token Vesting Schedule Visualizer with Interactive Cliff and Linear Unlock Chart",
            "labels": ["frontend", "tokenomics", "vesting", "charts", "production-critical"],
            "location": "frontend/src/components/VestingScheduleChart.tsx",
            "code": """// frontend/src/components/VestingScheduleChart.tsx
// Renders static chart without accounting for token revocation events or milestone cliffs""",
            "description": "Vesting schedule visualizer renders a basic linear line chart without displaying cliff periods, already-claimed tokens, revocable portions, or remaining lockup schedules.",
            "impact": "Token recipients and investors cannot verify exact token claim dates or contractual cliff milestones.",
            "fix": [
                "Implement stepped-area Chart.js visualizer showing cliff boundaries and continuous linear vesting.",
                "Display claimed vs claimable vs locked token totals with real-time countdown timer.",
                "Support one-click 'Claim Vested Tokens' transaction invocation.",
                "Add tests asserting exact token calculation at cliff and post-cliff intervals."
            ],
            "reference": "Tokenomics Engineering: Vesting Schedule & Cliff Visualization."
        },
        {
            "id": 289,
            "category": "FRONTEND",
            "title": "Cross-Chain Bridge Transfer Status Tracker with Multi-Hop Progress Stepper",
            "labels": ["frontend", "bridge", "cross-chain", "ux", "production-critical"],
            "location": "frontend/src/components/BridgeTransferTracker.tsx",
            "code": """// frontend/src/components/BridgeTransferTracker.tsx
// Lacks multi-hop status tracking; users see infinite loading spinner during 20-minute bridge transfers""",
            "description": "Cross-chain bridge UI shows a generic loading spinner while cross-chain transfers are pending, giving users no visibility into source chain confirmation, relayer submission, or destination minting.",
            "impact": "Anxious users assume funds are lost during normal bridge confirmation latency, flooding support channels.",
            "fix": [
                "Implement a 4-stage stepper: `Source Transaction Confirmed -> Relayer Picked Up -> Proof Generated -> Destination Minted`.",
                "Display live external block explorer transaction links for both source and destination networks.",
                "Persist active bridge tracking sessions in `localStorage` across browser refreshes.",
                "Add tests testing stepper transitions as bridge events stream in from WebSocket."
            ],
            "reference": "Cross-Chain Interoperability UX Guidelines & Transaction Stepper Architecture."
        },
        {
            "id": 290,
            "category": "FRONTEND",
            "title": "NFT Marketplace Grid Virtualization with Lazy Image Decoding and WebP Support",
            "labels": ["frontend", "nft", "performance", "marketplace", "production-critical"],
            "location": "frontend/src/components/AssetGallery.tsx",
            "code": """// frontend/src/components/AssetGallery.tsx
// Loads all NFT collection images eagerly without responsive srcset or placeholder blurs""",
            "description": "The asset gallery loads hundreds of uncompressed NFT images simultaneously without virtualization or lazy loading, consuming gigabytes of browser bandwidth and freezing mobile browsers.",
            "impact": "Browser out-of-memory crashes, heavy cellular data consumption, and poor page performance scores.",
            "fix": [
                "Virtualize NFT collection grid using `react-window` grid layouts.",
                "Enforce Next.js `<Image>` component with responsive `sizes`, WebP formatting, and blur placeholders.",
                "Implement progressive loading: render lightweight SVG shimmer while high-res artwork loads.",
                "Add tests verifying that off-screen images are not requested until scrolled into view."
            ],
            "reference": "Web Performance: Responsive Images, Lazy Loading, and Grid Virtualization."
        },
        {
            "id": 291,
            "category": "FRONTEND",
            "title": "Real-Time Oracle Data Feed Latency and Price Deviation Monitor",
            "labels": ["frontend", "oracle", "monitoring", "defi", "production-critical"],
            "location": "frontend/src/hooks/useOracleStatus.test.ts and frontend/src/components/OracleStatusWidget.tsx",
            "code": """// frontend/src/hooks/useOracleStatus.test.ts:52
// Warning: A function to advance timers was called but timers APIs are not replaced with fake timers!""",
            "description": "`useOracleStatus.test.ts` generates console warnings due to missing `jest.useFakeTimers()` configuration, and the oracle widget lacks visual alerts when feed timestamps exceed maximum staleness intervals.",
            "impact": "Developers rely on stalled or corrupted testnet oracles without knowing prices are out-of-date.",
            "fix": [
                "Configure `jest.useFakeTimers()` cleanly in `useOracleStatus.test.ts` to eliminate timer warnings.",
                "Display color-coded oracle health pills (Active < 60s, Stale > 300s, Down > 1800s).",
                "Graph real-time price deviation between oracle feeds and spot exchange prices.",
                "Verify hook test passes without console warnings or unhandled timeouts."
            ],
            "reference": "Oracle Monitoring Best Practices & Jest Fake Timers Configuration."
        },
        {
            "id": 292,
            "category": "FRONTEND",
            "title": "Decentralized Identity Credential Card Designer with QR Code Generator",
            "labels": ["frontend", "identity", "did", "qr", "production-critical"],
            "location": "frontend/src/components/DidCredentialCard.tsx and frontend/src/app/did/page.tsx",
            "code": """// frontend/src/components/DidCredentialCard.tsx
// Lacks SVG QR code generator; users cannot export verifiable credential proofs to mobile wallets""",
            "description": "DID identity management page displays raw credential metadata in plain text tables without support for generating standard W3C credential cards or QR codes for mobile wallet verification.",
            "impact": "Users cannot export or present decentralized identity credentials to real-world verifiers.",
            "fix": [
                "Implement SVG QR code generator encoding verifiable presentation claim tokens.",
                "Design customizable digital credential cards displaying issuer attestation and validity timestamps.",
                "Provide one-click export to Apple Wallet and Google Wallet passes.",
                "Add automated tests verifying QR code payload generation and parsing."
            ],
            "reference": "W3C Verifiable Credentials Presentation Exchange & QR Code Standards."
        },
        {
            "id": 293,
            "category": "FRONTEND",
            "title": "Prediction Market Odds Calculator with Parimutuel Probability Slider",
            "labels": ["frontend", "prediction-market", "math", "ux", "production-critical"],
            "location": "frontend/src/app/prediction-market/page.tsx",
            "code": """// frontend/src/app/prediction-market/page.tsx
// Uses linear ratio math; fails to account for market maker fees or dynamic probability slippage""",
            "description": "Prediction market page calculates potential betting returns using naive linear division without accounting for parimutuel pool fee deduction or dynamic odds shifting upon large bets.",
            "impact": "Bettors receive inaccurate payout projections, resulting in unexpected returns upon market settlement.",
            "fix": [
                "Implement exact parimutuel odds and potential payout math in `src/lib/predictionMarketMath.ts`.",
                "Add interactive bet sizing slider showing immediate probability impact.",
                "Display implied probability percentage bars with live updating odds.",
                "Add unit tests validating odds calculation across multi-outcome market pools."
            ],
            "reference": "Parimutuel Betting Mathematical Formulations & Market Maker Odds Modeling."
        },
        {
            "id": 294,
            "category": "FRONTEND",
            "title": "Parametric Insurance Claim Simulator with Satellite Weather Map Layer",
            "labels": ["frontend", "insurance", "maps", "visualization", "production-critical"],
            "location": "frontend/src/app/crop-insurance/page.tsx",
            "code": """// frontend/src/app/crop-insurance/page.tsx
// Renders static HTML table; lacks interactive geographic map coordinates or weather radar overlay""",
            "description": "Parametric crop insurance page displays policy coordinates as plain latitude/longitude text strings without interactive map visualization or simulated drought/flood trigger overlays.",
            "impact": "Underwriters and policyholders cannot visually verify geographic parcel coverage or weather triggers.",
            "fix": [
                "Integrate lightweight Leaflet / MapLibre map component showing insured agricultural parcel polygons.",
                "Add interactive weather layer displaying rainfall radar and historical precipitation contours.",
                "Simulate parametric contract payout triggers upon moving the drought threshold slider.",
                "Add tests validating map coordinate rendering and policy trigger simulations."
            ],
            "reference": "GIS Mapping in Parametric Agriculture Insurance & Leaflet Integration."
        },
        {
            "id": 295,
            "category": "FRONTEND",
            "title": "Automated Smart Contract Deployment Wizard with Multi-Network Presets",
            "labels": ["frontend", "deployer", "stellar", "wizard", "production-critical"],
            "location": "frontend/src/components/DeploymentWizard.tsx and frontend/src/components/NetworkSwitcher.tsx",
            "code": """// frontend/src/components/DeploymentWizard.tsx
// Fails to validate constructor argument types before submitting deployment transaction to RPC""",
            "description": "Contract deployment wizard submits contract initialization arguments without client-side type validation. Passing an invalid address or integer overflows causes transaction rejection and lost fee deposits.",
            "impact": "Failed deployment transactions, wasted developer fees, and confusing error screens.",
            "fix": [
                "Validate all constructor and initialization parameters against parsed contract ABI before submission.",
                "Provide multi-network presets (Testnet, Futurenet, Mainnet, Standalone Localhost).",
                "Display estimated initial storage deposit cost in Stroops before deployment confirmation.",
                "Add automated tests verifying wizard step transitions and deployment transaction creation."
            ],
            "reference": "Stellar Soroban Deployment Specifications & Network Passphrase Configuration."
        },
        {
            "id": 296,
            "category": "FRONTEND",
            "title": "Transaction History Ledger Inspector with Infinite Scroll and State Diff View",
            "labels": ["frontend", "history", "explorer", "stellar", "production-critical"],
            "location": "frontend/src/components/TransactionHistory.tsx and frontend/src/scripts/test-state-diff.mjs",
            "code": """// frontend/src/components/TransactionHistory.tsx
// Renders transaction history without showing storage ledger key state diffs or created entries""",
            "description": "Transaction history component displays transaction hashes and timestamps but does not show the ledger state modifications (created, modified, deleted storage keys) resulting from contract execution.",
            "impact": "Developers cannot verify state mutations without opening external block explorers.",
            "fix": [
                "Parse transaction meta XDR (`TransactionMetaV3`) to extract exact ledger entry modifications.",
                "Display side-by-side Before/After state diffs for all modified contract storage keys.",
                "Implement virtualized infinite scrolling for account transaction feeds.",
                "Add tests testing state diff parsing across contract invocations."
            ],
            "reference": "Stellar Transaction Meta (XDR) & State Differential Inspection."
        },
        {
            "id": 297,
            "category": "FRONTEND",
            "title": "Toast Notification Manager with Priority Queuing and Sound Cue Accessibility",
            "labels": ["frontend", "toast", "notifications", "accessibility", "production-critical"],
            "location": "frontend/src/lib/toastManager.ts and frontend/src/components/ToastViewport.tsx",
            "code": """// frontend/src/lib/toastManager.ts:22
// Unexpected any types in toast parameters; multiple concurrent errors overflow screen viewport""",
            "description": "Toast notification system renders unlimited simultaneous toast popups. When multiple background tasks fail, toasts cascade over the code editor, obscuring developer work and confusing screen readers.",
            "impact": "UI visual clutter, obscured code editors, and overwhelming auditory alerts for screen reader users.",
            "fix": [
                "Implement priority queue with a maximum of 3 concurrent visible toast notifications.",
                "Group duplicate error messages into a single toast with an incremented counter badge.",
                "Add subtle optional auditory cues for success and error events with accessibility toggles.",
                "Run `tests/lib/toastManager.test.ts` and verify clean priority queue behavior."
            ],
            "reference": "Accessible Toast Notifications & Alert Notification Guidelines."
        },
        {
            "id": 298,
            "category": "FRONTEND",
            "title": "Interactive Wasm Disassembly Side-by-Side Diff Viewer",
            "labels": ["frontend", "wasm", "diff", "wat", "production-critical"],
            "location": "frontend/src/components/WasmDiffViewer.tsx and frontend/src/app/wasm-inspector/page.tsx",
            "code": """// frontend/src/components/WasmDiffViewer.tsx
// Converts WASM to WAT on main thread; crashes browser tab when disassembling binaries > 100KB""",
            "description": "WASM disassembler converts WebAssembly bytecode to WebAssembly Text (WAT) format using `wabt.js` on the main UI thread. Large contract binaries freeze the entire browser window.",
            "impact": "Browser tab lockups when developers inspect or diff compiled contract bytecodes.",
            "fix": [
                "Execute `wabt.js` WASM-to-WAT disassembly in a dedicated Web Worker.",
                "Implement Monaco side-by-side diff editor showing exact WAT instruction changes.",
                "Highlight added/removed import sections, memory exports, and function tables.",
                "Add test suite verifying disassembly of sample Soroban contract binaries."
            ],
            "reference": "WebAssembly Text Format (WAT) & Monaco Diff Editor Best Practices."
        },
        {
            "id": 299,
            "category": "FRONTEND",
            "title": "Security Audit Scanner Banner with Real-Time Static Analysis Lint Hints",
            "labels": ["frontend", "security", "audit", "linter", "production-critical"],
            "location": "frontend/src/components/SecurityAuditBanner.tsx and frontend/src/app/audit/page.tsx",
            "code": """// frontend/src/components/SecurityAuditBanner.tsx
// Static mock findings displayed; does not scan active editor code buffer for security anti-patterns""",
            "description": "Security audit tab displays static dummy vulnerabilities instead of scanning the active Monaco editor code buffer for known Soroban security anti-patterns (missing auth, unconstrained math, missing TTL bumps).",
            "impact": "Developers deploy vulnerable smart contracts without receiving proactive in-editor security warnings.",
            "fix": [
                "Implement client-side AST linting detecting common Soroban security flaws in real time.",
                "Provide one-click 'Quick Fix' buttons applying secure code transformations directly to Monaco.",
                "Display a comprehensive contract security score (0-100%) with actionable recommendations.",
                "Add tests asserting accurate vulnerability detection across intentionally flawed contract samples."
            ],
            "reference": "Smart Contract Static Analysis Patterns & In-IDE Security Linters."
        },
        {
            "id": 300,
            "category": "FRONTEND",
            "title": "Template Library Explorer with One-Click Forking and Community Rating System",
            "labels": ["frontend", "templates", "marketplace", "production-critical"],
            "location": "frontend/src/services/templateService.ts and frontend/src/app/template-library/page.tsx",
            "code": """// frontend/src/services/templateService.ts:85
// Unexpected any types; template forking overwrites existing user workspaces without confirmation""",
            "description": "Template library allows developers to browse sample contracts (AMM, Escrow, NFT, DAO). Forking a template immediately overwrites active workspace files without prompting for confirmation or providing auto-backup.",
            "impact": "Accidental data loss where developers overwrite their custom contracts when exploring templates.",
            "fix": [
                "Display modal confirmation warning before replacing active workspace code.",
                "Provide an option to fork template into a brand new project namespace.",
                "Support template search, category filtering (DeFi, Gaming, RWA, Identity), and difficulty badges.",
                "Add automated tests verifying safe template forking and workspace isolation."
            ],
            "reference": "Developer Onboarding & Template Scaffolding Best Practices."
        },
        {
            "id": 301,
            "category": "FRONTEND",
            "title": "Storage Browser for Live On-Chain Contract State and Key Deserialization",
            "labels": ["frontend", "storage", "explorer", "stellar", "production-critical"],
            "location": "frontend/src/app/storage-browser/page.tsx and frontend/src/services/wasmXdrParser.ts",
            "code": """// frontend/src/app/storage-browser/page.tsx
// Fails to parse complex map/tuple storage keys; displays raw hex strings instead of decoded values""",
            "description": "The on-chain storage browser displays contract storage entries as raw base64 hex strings rather than decoding keys and values according to the contract's ABI specification.",
            "impact": "Developers cannot inspect live contract storage state during testing and debugging.",
            "fix": [
                "Decode storage keys and values using contract ABI metadata via `@stellar/stellar-sdk`.",
                "Display storage entry TTL status, indicating ledgers remaining until archival.",
                "Provide one-click 'Bump TTL' transaction invocation for expiring persistent entries.",
                "Add unit tests validating decoding of complex struct keys and enum values."
            ],
            "reference": "Stellar Soroban Ledger Storage Architecture & State Inspection."
        },
        {
            "id": 302,
            "category": "FRONTEND",
            "title": "API Rate Limit Status Banner with Proactive Cooldown Timer and Quota Gauge",
            "labels": ["frontend", "rate-limiting", "ux", "production-critical"],
            "location": "frontend/src/app/rate-limits/page.tsx and frontend/src/components/RateLimitBanner.tsx",
            "code": """// frontend/src/components/RateLimitBanner.tsx
// Lacks proactive warning; only appears after HTTP 429 error has already aborted user operation""",
            "description": "Rate limit indicators only appear reactively after an API request fails with HTTP 429 Too Many Requests, disrupting user compilation or deployment workflows without advance notice.",
            "impact": "Frustrating developer experience; unexpected transaction and compilation failures.",
            "fix": [
                "Read `X-RateLimit-Remaining` and `X-RateLimit-Reset` response headers on every API interaction.",
                "Display a subtle quota warning banner when remaining requests fall below 15%.",
                "Provide a live countdown cooldown timer showing exact seconds until quota resets.",
                "Add tests testing proactive banner display upon receiving low-quota headers."
            ],
            "reference": "API Client Rate Limiting UI/UX Patterns."
        },
        {
            "id": 303,
            "category": "FRONTEND",
            "title": "Multi-Currency Value Display with Real-Time Fiat Conversion and Stroop Formatting",
            "labels": ["frontend", "i18n", "currency", "tokens", "production-critical"],
            "location": "frontend/src/utils/formatters.ts and frontend/src/components/AssetBalanceCard.tsx",
            "code": """// frontend/src/components/AssetBalanceCard.tsx
// Displays raw integer Stroops (e.g. 10000000) without decimal scaling or fiat USD approximations""",
            "description": "Token and XLM balances are displayed as raw integer Stroops without formatting decimals (1 XLM = $10^7$ Stroops) or showing approximate USD fiat value, confusing non-technical users.",
            "impact": "User confusion regarding transaction amounts, risking accidental over-funding or incorrect token transfers.",
            "fix": [
                "Format token amounts using standard 7-decimal scaling: `10000000 -> 1.0000000 XLM`.",
                "Fetch live XLM/USD exchange rates to display fiat conversions (`$0.12 USD`).",
                "Support international locale formatting (e.g., European comma decimal separators).",
                "Add unit tests validating formatting across micro-stroops and multi-million token values."
            ],
            "reference": "Stellar Lumens (XLM) Stroop Denomination Guidelines."
        },
        {
            "id": 304,
            "category": "FRONTEND",
            "title": "Contract Verification Status Badge with Reproducible Build Inspector",
            "labels": ["frontend", "verification", "explorer", "production-critical"],
            "location": "frontend/src/components/VerificationBadge.tsx and frontend/src/app/audit/page.tsx",
            "code": """// frontend/src/components/VerificationBadge.tsx
// Displays hardcoded 'Verified' badge without checking backend verification API or bytecode hashes""",
            "description": "Verification badge displays static green shields regardless of whether deployed contract bytecode matches verified source code, giving users false confidence in unverified contracts.",
            "impact": "Security risk: users interact with unverified or potentially malicious contracts believing they are verified.",
            "fix": [
                "Query backend verification API (`/api/v1/verify/:contractId`) to fetch cryptographic build attestations.",
                "Display exact compiler version, optimization level, and source commit SHA in an inspection drawer.",
                "Show verified green checkmark badge only for cryptographically matching builds.",
                "Add tests validating badge state rendering for Verified, Unverified, and Mismatched contracts."
            ],
            "reference": "Smart Contract Transparency & Open Source Verification Standards."
        },
        {
            "id": 305,
            "category": "FRONTEND",
            "title": "WASM Heap Memory Profiler with Dynamic Allocation Heatmap",
            "labels": ["frontend", "wasm", "profiler", "memory", "production-critical"],
            "location": "frontend/src/components/WasmMemoryProfiler.tsx and frontend/src/__tests__/components/WasmMemoryProfiler.test.tsx",
            "code": """// frontend/src/components/WasmMemoryProfiler.tsx
// Canvas redraw creates memory leaks by failing to release ImageData buffers between ticks""",
            "description": "The WASM memory profiler visualizes memory page allocations during contract simulation. Canvas memory allocations are not recycled between frames, resulting in browser tab memory leaks.",
            "impact": "Browser tab crashes when profiling complex smart contracts over extended simulation runs.",
            "fix": [
                "Recycle `ImageData` pixel buffers using double-buffering canvas techniques.",
                "Display a memory allocation heatmap showing stack vs heap vs data segment usage.",
                "Alert developers when memory consumption approaches Soroban's 256KB memory ceiling.",
                "Verify `WasmMemoryProfiler.test.tsx` passes without memory leak warnings."
            ],
            "reference": "WebAssembly Linear Memory Architecture & Canvas Performance Optimization."
        },
        {
            "id": 306,
            "category": "FRONTEND",
            "title": "User Session Timeout Warning Modal with Secure Re-Authentication Handshake",
            "labels": ["frontend", "auth", "session", "security", "production-critical"],
            "location": "frontend/src/components/SessionTimeoutModal.tsx and frontend/src/components/providers/AuthProvider.tsx",
            "code": """// frontend/src/components/providers/AuthProvider.tsx
// Silently expires JWT token; users only discover session loss when a save action fails with 401""",
            "description": "When a user's JWT authentication token expires, the application provides no advance warning. When the user attempts to compile, deploy, or save work, the request fails with HTTP 401 and unsaved state is lost.",
            "impact": "Frustrating loss of unsaved contract code when sessions expire silently in the background.",
            "fix": [
                "Monitor JWT expiration and display a non-intrusive warning modal 2 minutes before timeout.",
                "Provide in-place re-authentication handshake without navigating away from the active editor.",
                "Automatically backup unsaved editor buffers to `localStorage` before session termination.",
                "Add automated tests verifying session modal countdown and refresh token renewal."
            ],
            "reference": "OWASP Session Management Cheat Sheet: Session Timeout Warnings."
        },
        {
            "id": 307,
            "category": "FRONTEND",
            "title": "Keyboard Shortcut Customizer with Preset Bindings for VSCode, Vim, and Sublime",
            "labels": ["frontend", "shortcuts", "vim", "ide", "production-critical"],
            "location": "frontend/src/components/KeyboardShortcutsModal.tsx and frontend/src/hooks/useKeyboardShortcuts.ts",
            "code": """// frontend/src/hooks/useKeyboardShortcuts.ts
// Hardcoded Mac Cmd shortcuts break on Windows/Linux; lacks alternative keymap configuration""",
            "description": "Keyboard shortcuts are hardcoded to macOS `Cmd` keys, failing on Windows/Linux systems. Developers accustomed to Vim or Sublime Text navigation cannot configure custom key bindings.",
            "impact": "High friction for Windows/Linux developers and developers accustomed to Vim navigation.",
            "fix": [
                "Dynamically bind `Cmd` on macOS and `Ctrl` on Windows/Linux.",
                "Integrate official Monaco Vim mode extension (`monaco-vim`) with one-click user toggle.",
                "Provide interactive keyboard shortcut customizer modal allowing users to remap hotkeys.",
                "Add tests testing shortcut execution across Windows (`Ctrl+S`) and Mac (`Cmd+S`) key events."
            ],
            "reference": "Monaco Editor Keybinding Architecture & Vim Keymap Standards."
        },
        {
            "id": 308,
            "category": "FRONTEND",
            "title": "Network Switcher with Live RPC Latency Ping and Automatic Network Reconfiguration",
            "labels": ["frontend", "network", "stellar", "rpc", "production-critical"],
            "location": "frontend/src/components/NetworkSwitcher.tsx and frontend/src/__tests__/components/NetworkSwitcher.test.tsx",
            "code": """// frontend/src/components/NetworkSwitcher.tsx:6
// act() is defined but never used; switching networks does not re-verify contract client addresses""",
            "description": "Switching active Stellar networks (Testnet to Futurenet or Localhost) updates the global network state variable but fails to invalidate deployed contract address caches or ping RPC node latency.",
            "impact": "Developers invoke contract calls against Testnet using Futurenet contract IDs, causing cryptic transaction failures.",
            "fix": [
                "Ping active RPC endpoints every 15 seconds to display live round-trip latency in milliseconds.",
                "Automatically clear and reload deployed contract address registers when the network changes.",
                "Warn developers if their connected wallet network diverges from the playground network.",
                "Verify `NetworkSwitcher.test.tsx` passes with zero ESLint or React `act()` warnings."
            ],
            "reference": "Multi-Network dApp Architecture & RPC Latency Monitoring."
        },
        {
            "id": 309,
            "category": "FRONTEND",
            "title": "In-Browser Rust Code Formatter with Configurable Heuristics and rustfmt Engine",
            "labels": ["frontend", "rustfmt", "formatter", "ide", "production-critical"],
            "location": "frontend/src/lib/rustfmtDiagnostics.ts and frontend/src/__tests__/lib/rustfmtDiagnostics.test.ts",
            "code": """// frontend/src/lib/rustfmtDiagnostics.ts
// Formatter runs synchronously on main thread, dropping frames on files exceeding 500 lines""",
            "description": "In-browser Rust formatting (`@scalar/rust-fmt`) formats code synchronously on the main thread, causing noticeable UI stuttering when formatting large contract files or on 'Format on Save'.",
            "impact": "UI thread lockup on 'Format on Save' in multi-contract codebases.",
            "fix": [
                "Offload `@scalar/rust-fmt` execution to a dedicated background Web Worker.",
                "Support user-configurable `rustfmt.toml` heuristics (tab width, max width, struct styling).",
                "Provide seamless 'Format on Save' integration with Monaco editor.",
                "Verify `rustfmtDiagnostics.test.ts` passes with sub-50ms formatting execution times."
            ],
            "reference": "Rustfmt Configuration Heuristics & Web Worker Formatting Architecture."
        },
        {
            "id": 310,
            "category": "FRONTEND",
            "title": "Production Global Error Boundary with One-Click Anonymized Crash Report Generation",
            "labels": ["frontend", "error-boundary", "telemetry", "production-critical", "launch-gate"],
            "location": "frontend/src/components/ErrorBoundary.tsx and frontend/src/__tests__/components/RootLayout.test.tsx",
            "code": """// frontend/src/components/ErrorBoundary.tsx
// Displays generic white screen crash without error recovery options or crash dump generator""",
            "description": "When an unhandled React exception occurs in a child component (e.g. malformed XDR or canvas render crash), the entire application unmounts to a blank white screen without offering state recovery.",
            "impact": "Catastrophic user experience: users lose all active work and must completely reload the page.",
            "fix": [
                "Implement granular React Error Boundaries around Monaco, ReactFlow, and the Navigation panels.",
                "Provide a one-click 'Recover Workspace' button that restores code buffers from `localStorage`.",
                "Generate an anonymized crash report payload with sanitized component stack traces.",
                "Add tests testing error boundary catching and state recovery workflows."
            ],
            "reference": "React 19 Error Handling Best Practices & Crash Reporting Architecture."
        }
    ]

def generate_markdown(contracts, backend, frontend):
    md = []
    md.append("# Soroban Playground: Final Production Readiness Gate (150 Master Issues)\n\n")
    md.append("> **Final Launch Gate:** This master catalog contains the **150 advanced issues (50 Smart Contract, 50 Backend, 50 Frontend)** required for final production certification and mainnet launch of the Soroban Playground. Resolving these issues completes full enterprise resilience, high-throughput scalability, institutional security, and polished developer UX.\n\n")
    md.append("All issues follow the official format specification of [Issue #912](https://github.com/StellarDevHub/soroban-playground/issues/912).\n\n")
    md.append("## Production Gate Overview\n")
    md.append("| Scope | Category | Issue Range | Key Production Objectives |\n")
    md.append("|---|---|---|---|\n")
    md.append("| **Smart Contracts** | Advanced Protocols & Verification | #161 – #210 | Soroban SDK client migration, storage TTL lifecycles, reentrancy guards, invariant verification, DeFi completeness |\n")
    md.append("| **Backend** | Distributed Scale & Security | #211 – #260 | Parameterized SQL queries, Redis cluster resilience, BullMQ DLQ, gRPC mTLS, Zod validation, telemetry |\n")
    md.append("| **Frontend** | Enterprise IDE & Web3 UX | #261 – #310 | Next.js 16 unification, native addon isolation, WebAssembly workers, passkey auth, WCAG AAA accessibility |\n\n")
    md.append("---\n\n")

    sections = [
        ("Phase 1: 50 Advanced Smart Contract Production Issues (#161 - #210)", contracts),
        ("Phase 2: 50 Advanced Backend Architecture & Security Issues (#211 - #260)", backend),
        ("Phase 3: 50 Advanced Frontend & Monaco IDE Issues (#261 - #310)", frontend)
    ]

    for section_title, issues in sections:
        md.append(f"# {section_title}\n\n")
        for issue in issues:
            md.append(f"## Issue #{issue['id']}: [{issue['category']}] {issue['title']}\n\n")
            md.append(f"**Labels:** `{', '.join(issue['labels'])}`\n\n")
            md.append("### Description\n")
            md.append(f"{issue['description']}\n\n")
            md.append("### Location\n")
            md.append(f"`{issue['location']}`:\n")
            md.append(f"```rust\n{issue['code']}\n```\n\n" if issue['category'] == 'CONTRACT' else f"```javascript\n{issue['code']}\n```\n\n")
            md.append("### Impact\n")
            md.append(f"{issue['impact']}\n\n")
            md.append("### Required Fix\n")
            for step in issue['fix']:
                md.append(f"- {step}\n")
            md.append("\n### Reference\n")
            md.append(f"{issue['reference']}\n\n")
            md.append("---\n\n")

    return "".join(md)

def main():
    contracts = get_contract_issues()
    backend = get_backend_issues()
    frontend = get_frontend_issues()

    assert len(contracts) == 50, f"Expected 50 contract issues, got {len(contracts)}"
    assert len(backend) == 50, f"Expected 50 backend issues, got {len(backend)}"
    assert len(frontend) == 50, f"Expected 50 frontend issues, got {len(frontend)}"

    all_issues = contracts + backend + frontend
    assert len(all_issues) == 150, f"Expected 150 total issues, got {len(all_issues)}"

    # Generate JSON
    data_dir = os.path.join(os.getcwd(), 'data')
    os.makedirs(data_dir, exist_ok=True)
    json_path = os.path.join(data_dir, 'final_production_150_issues.json')
    with open(json_path, 'w', encoding='utf-8') as f:
        json.dump(all_issues, f, indent=2)
    print(f"Generated {len(all_issues)} issues in JSON format: {json_path}")

    # Generate Markdown
    md_content = generate_markdown(contracts, backend, frontend)
    md_path = os.path.join(os.getcwd(), 'FINAL_PRODUCTION_150_ISSUES.md')
    with open(md_path, 'w', encoding='utf-8') as f:
        f.write(md_content)
    print(f"Generated {len(all_issues)} issues in Markdown format: {md_path}")

if __name__ == '__main__':
    main()
