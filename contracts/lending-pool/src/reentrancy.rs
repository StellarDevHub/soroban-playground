// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

//! Read-only reentrancy guard (#2314).
//!
//! Every state-changing entry point holds a lock for the duration of its
//! execution. When the lock is taken, the pool's last *settled* aggregate
//! state (totals, index, share supply and the price feed) is snapshotted, and
//! read-only queries consult the lock:
//!
//! | Query                                                    | While locked            |
//! |----------------------------------------------------------|-------------------------|
//! | `get_stats`, `get_price`, `get_borrow_rate`,             | settled snapshot (the   |
//! | `get_utilization`, `get_borrow_index`,                   | pre-call values, never  |
//! | `s_token_to_underlying`                                  | partially updated ones) |
//! | `get_user_position`, `get_health_factor`, auction and    | revert with `Reentrant` |
//! | stability-pool views                                     |                         |
//! | `is_locked`                                              | freely readable         |
//!
//! Call-site audit: the pool currently makes no cross-contract calls
//! (balances are pure accounting), and the Soroban host already rejects a
//! callback that re-enters a contract on the call stack. The guard makes the
//! settled-value guarantee explicit and protects any call site added later
//! (token transfers, receiver hooks).
//!
//! The lock lives in temporary storage and is always released when the entry
//! point returns; if execution fails, the host rolls back the whole frame,
//! lock included.

use soroban_sdk::{contracttype, symbol_short, Env, Map, Symbol};

use crate::{Error, PriceEntry};

const KEY_LOCK: Symbol = symbol_short!("rg_lock");
const KEY_SETTLED: Symbol = symbol_short!("rg_settl");

/// Aggregate pool state as it was before the current entry point started.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettledState {
    pub total_deposited: i128,
    pub total_borrowed: i128,
    pub bad_debt: i128,
    pub borrow_index: i128,
    pub s_token_supply: i128,
    pub prices: Map<u32, PriceEntry>,
}

pub fn is_locked(env: &Env) -> bool {
    env.storage().temporary().has(&KEY_LOCK)
}

/// The settled snapshot, available only while an entry point is executing.
pub fn settled(env: &Env) -> Option<SettledState> {
    if !is_locked(env) {
        return None;
    }
    env.storage().temporary().get(&KEY_SETTLED)
}

/// Take the lock and snapshot the settled state. Fails if already held.
pub fn lock(env: &Env) -> Result<(), Error> {
    if is_locked(env) {
        return Err(Error::Reentrant);
    }
    let snapshot = SettledState {
        total_deposited: crate::get_total_deposited(env),
        total_borrowed: crate::get_total_borrowed(env),
        bad_debt: crate::get_bad_debt(env),
        borrow_index: crate::get_borrow_index(env),
        s_token_supply: crate::get_s_token_supply(env),
        prices: crate::get_price_feed(env),
    };
    env.storage().temporary().set(&KEY_SETTLED, &snapshot);
    env.storage().temporary().set(&KEY_LOCK, &true);
    Ok(())
}

pub fn unlock(env: &Env) {
    env.storage().temporary().remove(&KEY_LOCK);
    env.storage().temporary().remove(&KEY_SETTLED);
}

/// RAII guard: holds the lock until dropped at the end of the entry point.
pub struct Guard {
    env: Env,
}

impl Guard {
    pub fn enter(env: &Env) -> Result<Self, Error> {
        lock(env)?;
        Ok(Guard { env: env.clone() })
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        unlock(&self.env);
    }
}

/// Revert a query that has no settled snapshot while the pool is mid-execution.
pub fn revert_if_locked(env: &Env) {
    if is_locked(env) {
        soroban_sdk::panic_with_error!(env, Error::Reentrant);
    }
}
