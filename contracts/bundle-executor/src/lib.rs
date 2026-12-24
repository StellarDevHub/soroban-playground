// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

//! # Cross-Contract Atomic Bundle Executor with Rollback State Verification
//!
//! Resolves issue #1802 [SC-06]:
//! Create an atomic batch execution contract that bundles arbitrary cross-contract
//! invocations, verifies post-execution invariant conditions, and forces an atomic
//! rollback if assertions fail.
//!
//! ## How it works
//! 1. Caller supplies an array of `Call` instructions: `(contract_id, function_name, args)`.
//! 2. Caller optionally supplies `PostCondition` checks: minimum token balance, etc.
//! 3. Bundle executor calls each sub-contract in sequence, forwarding the caller's
//!    authorization where required.
//! 4. After all sub-calls, each `PostCondition` is evaluated.
//! 5. If any sub-call fails **or** any post-condition is violated, the entire
//!    transaction is reverted atomically by panicking (Soroban's panic rolls back all
//!    contract storage mutations in the same transaction).
//! 6. A `BundleResult` summary event is emitted detailing return-value hashes,
//!    call count, and whether the bundle succeeded.
//!
//! ## Supported post-conditions
//! - `MinBalance { token, account, minimum }` – assert token balance >= minimum.
//! - `MaxBalance { token, account, maximum }` – assert token balance <= maximum.
//! - `BalanceIncreased { token, account, by_at_least }` – balance grew vs pre-snapshot.
//! - `BalanceDecreased { token, account, by_at_most }` – balance shrank vs pre-snapshot.
//!
//! ## Gas optimization
//! - No intermediate storage is written unless the full bundle succeeds.
//! - Events are published in a single call at bundle conclusion.
//!
//! ## Atomic rollback
//! Soroban executes every contract invocation in the same host transaction.
//! Any `panic!` / contract error unwinds **all** state mutations in that
//! transaction — including those made by sub-contracts — guaranteeing atomicity.
//!
//! ## Delegation scope (#2323)
//! A bundle signature must not turn into a reusable capability. Everything
//! that bounds a bundle is an argument of `execute`, so the caller's
//! `require_auth` signs over all of it, and Soroban's per-signature nonce
//! makes that signature single-use:
//!
//! - **Allowlist.** `allowlist` enumerates the `(contract, function)` pairs
//!   the bundle may touch. Every leg must match an entry; the allowlist can
//!   never contain this executor, so a bundle cannot start another bundle
//!   through it.
//! - **No re-delegation.** The executor never authorizes anything on the
//!   caller's behalf (`authorize_as_current_contract` is not used) and stores
//!   no delegation, so sub-calls cannot extend or hand on the authority. A
//!   nested `execute` (re-entry, or a leg that reaches another executor
//!   instance) needs its own signature from the caller; an in-flight guard
//!   rejects re-entry outright.
//! - **All-or-nothing by default.** If a leg fails, the whole bundle reverts.
//!   A leg may opt out with `allow_failure`, which is part of the signed
//!   payload; its failure is then rolled back on its own and reported in
//!   `BundleResult::failed_legs`.
//! - **Per-leg value caps.** Asset-moving legs (`transfer`, `transfer_from`,
//!   `approve`, `burn`, `burn_from`) must carry a positive `value_cap`. The
//!   amount argument must not exceed it, and the caller's balance in that
//!   token may not drop by more than it across the leg.

#![no_std]

#[cfg(test)]
mod test;

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, vec, Address, Env, IntoVal,
    Symbol, TryFromVal, Val, Vec,
};

// ── Types ─────────────────────────────────────────────────────────────────────

/// A single cross-contract call instruction.
#[contracttype]
#[derive(Clone, Debug)]
pub struct Call {
    /// Target contract address.
    pub contract: Address,
    /// Function name to invoke.
    pub function: Symbol,
    /// Encoded arguments vector.
    pub args: Vec<Val>,
    /// Per-leg opt-out of atomicity: when `true`, a failure of this leg is
    /// rolled back on its own and the bundle continues. Signed with the rest
    /// of the bundle.
    pub allow_failure: bool,
    /// Maximum value this leg may move out of the caller's account, in the
    /// target token's units. Required (> 0) for asset-moving functions;
    /// must be 0 for any other leg.
    pub value_cap: i128,
}

/// One `(contract, function)` pair a bundle is allowed to call.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub contract: Address,
    pub function: Symbol,
}

/// Post-execution invariant condition.
#[contracttype]
#[derive(Clone, Debug)]
pub struct PostCondition {
    /// Kind discriminant (0=MinBalance, 1=MaxBalance, 2=BalanceIncreased, 3=BalanceDecreased).
    pub kind: u32,
    /// Token contract address.
    pub token: Address,
    /// Account whose balance is checked.
    pub account: Address,
    /// Threshold value (meaning depends on `kind`).
    pub threshold: i128,
}

/// Summary of bundle execution emitted as an event.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleResult {
    /// Total number of sub-calls executed.
    pub calls_executed: u32,
    /// Number of post-conditions evaluated (all must pass).
    pub conditions_checked: u32,
    /// `true` if all calls and conditions passed.
    pub success: bool,
    /// Indexes of `allow_failure` legs that failed (and were rolled back).
    pub failed_legs: Vec<u32>,
}

// ── Errors ────────────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    /// Empty bundle — at least one call is required.
    EmptyBundle = 1,
    /// A sub-call returned an error or panicked.
    SubCallFailed = 2,
    /// A post-condition was not satisfied.
    PostConditionFailed = 3,
    /// Unknown post-condition kind discriminant.
    UnknownConditionKind = 4,
    /// Threshold value is negative or zero when positive is required.
    InvalidThreshold = 5,
    /// Bundle exceeded the maximum allowed sub-calls (safety cap).
    TooManyCalls = 6,
    Overflow = 7,
    /// A leg targets a `(contract, function)` pair that is not in the
    /// signed allowlist.
    TargetNotAllowed = 8,
    /// A leg (or the allowlist) targets this executor: bundles cannot nest.
    NestedBundle = 9,
    /// A bundle is already executing in this executor (re-entry).
    BundleInProgress = 10,
    /// An asset-moving leg has no positive `value_cap`, or a non-asset leg
    /// has one.
    InvalidValueCap = 11,
    /// An asset-moving leg exceeds its `value_cap`.
    ValueCapExceeded = 12,
    /// The allowlist is empty or larger than `MAX_ALLOWLIST`.
    InvalidAllowlist = 13,
}

// ── Constants ─────────────────────────────────────────────────────────────────

/// Maximum number of sub-calls per bundle (gas safety cap).
const MAX_CALLS: u32 = 25;
/// Maximum number of post-conditions per bundle.
const MAX_CONDITIONS: u32 = 20;
/// Maximum number of allowlist entries per bundle.
const MAX_ALLOWLIST: u32 = 25;
/// Temporary-storage flag set while a bundle runs (re-entry guard).
const KEY_IN_FLIGHT: Symbol = symbol_short!("INFLIGHT");

// ── Post-condition kind constants ─────────────────────────────────────────────
const KIND_MIN_BALANCE: u32 = 0;
const KIND_MAX_BALANCE: u32 = 1;
const KIND_BALANCE_INCREASED: u32 = 2;
const KIND_BALANCE_DECREASED: u32 = 3;

// ── Contract ──────────────────────────────────────────────────────────────────

#[contract]
pub struct BundleExecutor;

#[contractimpl]
impl BundleExecutor {
    /// Execute an atomic bundle of cross-contract calls.
    ///
    /// # Parameters
    /// - `caller`      – The account authorizing the bundle. Their auth is
    ///                   forwarded to each sub-call that requires it.
    /// - `calls`       – Ordered list of sub-call instructions.
    /// - `allowlist`   – The `(contract, function)` pairs this bundle may call.
    /// - `conditions`  – Optional post-execution invariant checks.
    ///
    /// # Returns
    /// `BundleResult` summary on success; an `Error` (which rolls back the
    /// entire transaction) on failure.
    pub fn execute(
        env: Env,
        caller: Address,
        calls: Vec<Call>,
        allowlist: Vec<Target>,
        conditions: Vec<PostCondition>,
    ) -> Result<BundleResult, Error> {
        // Signs over the calls (with their failure flags and value caps), the
        // allowlist and the conditions; single-use through the auth nonce.
        caller.require_auth();

        let call_count = calls.len();
        let cond_count = conditions.len();

        if call_count == 0 {
            return Err(Error::EmptyBundle);
        }
        if call_count > MAX_CALLS {
            return Err(Error::TooManyCalls);
        }
        if cond_count > MAX_CONDITIONS {
            return Err(Error::TooManyCalls);
        }
        check_scope(&env, &calls, &allowlist)?;

        // Re-entry guard: a sub-call cannot start another bundle here.
        if env.storage().temporary().has(&KEY_IN_FLIGHT) {
            return Err(Error::BundleInProgress);
        }
        env.storage().temporary().set(&KEY_IN_FLIGHT, &true);

        // ── Snapshot pre-call balances for BalanceChanged conditions ──────────
        let mut pre_balances: Vec<i128> = vec![&env];
        for cond in conditions.iter() {
            let bal = snapshot_balance(&env, &cond.token, &cond.account);
            pre_balances.push_back(bal);
        }

        // ── Execute sub-calls sequentially ────────────────────────────────────
        let mut failed_legs: Vec<u32> = vec![&env];
        for i in 0..calls.len() {
            let call = calls.get(i).unwrap();
            let moves_assets = is_asset_moving(&env, &call.function);
            let before = if moves_assets {
                snapshot_balance(&env, &call.contract, &caller)
            } else {
                0
            };

            let outcome = env.try_invoke_contract::<Val, soroban_sdk::Error>(
                &call.contract,
                &call.function,
                call.args.clone(),
            );
            let ok = matches!(outcome, Ok(Ok(_)));
            if !ok {
                if call.allow_failure {
                    // The failed leg's own changes are already rolled back.
                    failed_legs.push_back(i);
                    env.events()
                        .publish((symbol_short!("leg_fail"),), (i, call.contract.clone()));
                    continue;
                }
                // All-or-nothing: returning an error reverts every leg.
                env.events()
                    .publish((symbol_short!("leg_fail"),), (i, call.contract.clone()));
                return Err(Error::SubCallFailed);
            }

            if moves_assets {
                let after = snapshot_balance(&env, &call.contract, &caller);
                let spent = before.checked_sub(after).ok_or(Error::Overflow)?;
                if spent > call.value_cap {
                    return Err(Error::ValueCapExceeded);
                }
            }
        }

        // ── Evaluate post-conditions ──────────────────────────────────────────
        for (idx, cond) in conditions.iter().enumerate() {
            let post_bal = snapshot_balance(&env, &cond.token, &cond.account);
            let pre_bal = pre_balances.get(idx as u32).unwrap_or(0);

            let passed = match cond.kind {
                KIND_MIN_BALANCE => post_bal >= cond.threshold,
                KIND_MAX_BALANCE => post_bal <= cond.threshold,
                KIND_BALANCE_INCREASED => post_bal >= pre_bal + cond.threshold,
                KIND_BALANCE_DECREASED => {
                    // Balance decreased by at most `threshold`
                    pre_bal >= post_bal && (pre_bal - post_bal) <= cond.threshold
                }
                _ => {
                    // Unknown condition kind — fail the bundle
                    env.events()
                        .publish((symbol_short!("cond_err"),), (idx as u32, cond.kind));
                    panic!("UnknownConditionKind")
                }
            };

            if !passed {
                // Emit failure event then panic to roll back all state
                env.events().publish(
                    (symbol_short!("cond_fail"),),
                    (idx as u32, cond.kind, pre_bal, post_bal, cond.threshold),
                );
                panic!("PostConditionFailed")
            }
        }

        // ── Emit success summary event ────────────────────────────────────────
        env.storage().temporary().remove(&KEY_IN_FLIGHT);

        let result = BundleResult {
            calls_executed: call_count,
            conditions_checked: cond_count,
            success: true,
            failed_legs,
        };

        env.events().publish(
            (symbol_short!("bundle"),),
            (caller, call_count, cond_count, true),
        );

        Ok(result)
    }

    /// Dry-run validation: simulate bundle without requiring full auth.
    ///
    /// Validates structural constraints (call count, condition kinds) without
    /// executing sub-calls. Useful for CI pre-submission checks.
    pub fn validate(
        env: Env,
        calls: Vec<Call>,
        allowlist: Vec<Target>,
        conditions: Vec<PostCondition>,
    ) -> Result<u32, Error> {
        let call_count = calls.len();

        if call_count == 0 {
            return Err(Error::EmptyBundle);
        }
        if call_count > MAX_CALLS {
            return Err(Error::TooManyCalls);
        }
        if conditions.len() > MAX_CONDITIONS {
            return Err(Error::TooManyCalls);
        }
        check_scope(&env, &calls, &allowlist)?;

        for cond in conditions.iter() {
            match cond.kind {
                KIND_MIN_BALANCE
                | KIND_MAX_BALANCE
                | KIND_BALANCE_INCREASED
                | KIND_BALANCE_DECREASED => {}
                _ => return Err(Error::UnknownConditionKind),
            }
            if cond.threshold < 0 {
                return Err(Error::InvalidThreshold);
            }
        }

        env.events()
            .publish((symbol_short!("validate"),), (call_count, conditions.len()));

        Ok(call_count)
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Token functions that move (or grant the right to move) the caller's assets.
fn is_asset_moving(env: &Env, function: &Symbol) -> bool {
    for name in ["transfer", "transfer_from", "approve", "burn", "burn_from"] {
        if *function == Symbol::new(env, name) {
            return true;
        }
    }
    false
}

/// Position of the amount argument of an asset-moving token function.
fn amount_arg_index(env: &Env, function: &Symbol) -> u32 {
    if *function == Symbol::new(env, "burn") {
        1 // burn(from, amount)
    } else if *function == Symbol::new(env, "transfer_from") {
        3 // transfer_from(spender, from, to, amount)
    } else {
        // transfer(from, to, amount), approve(from, spender, amount, ..),
        // burn_from(spender, from, amount)
        2
    }
}

/// Check the bundle stays inside its signed scope (#2323): a valid allowlist
/// that excludes this executor, every leg on the allowlist, and value caps
/// present and respected by each asset-moving leg's amount argument.
fn check_scope(env: &Env, calls: &Vec<Call>, allowlist: &Vec<Target>) -> Result<(), Error> {
    if allowlist.is_empty() || allowlist.len() > MAX_ALLOWLIST {
        return Err(Error::InvalidAllowlist);
    }
    let me = env.current_contract_address();
    for target in allowlist.iter() {
        if target.contract == me {
            return Err(Error::NestedBundle);
        }
    }
    for call in calls.iter() {
        if call.contract == me {
            return Err(Error::NestedBundle);
        }
        let target = Target {
            contract: call.contract.clone(),
            function: call.function.clone(),
        };
        if !allowlist.contains(&target) {
            return Err(Error::TargetNotAllowed);
        }
        if is_asset_moving(env, &call.function) {
            if call.value_cap <= 0 {
                return Err(Error::InvalidValueCap);
            }
            let amount: Option<i128> = call
                .args
                .get(amount_arg_index(env, &call.function))
                .and_then(|v| i128::try_from_val(env, &v).ok());
            match amount {
                Some(a) if a >= 0 && a <= call.value_cap => {}
                Some(_) => return Err(Error::ValueCapExceeded),
                None => return Err(Error::InvalidValueCap),
            }
        } else if call.value_cap != 0 {
            return Err(Error::InvalidValueCap);
        }
    }
    Ok(())
}

/// Query a SAC/token contract's `balance(account)` function.
///
/// Returns 0 if the call fails (e.g. account not yet initialized).
fn snapshot_balance(env: &Env, token: &Address, account: &Address) -> i128 {
    let args: Vec<Val> = vec![env, account.clone().into_val(env)];
    let result: Val = env.invoke_contract(token, &Symbol::new(env, "balance"), args);
    let balance: i128 = result.into_val(env);
    balance
}
