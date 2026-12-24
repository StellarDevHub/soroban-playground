// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

use crate::types::{InterestIndices, InterestRateConfig, UserPosition};
use soroban_sdk::{contracttype, Address, Env};

// ── Storage keys ──────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Initialized,
    Position(Address),
    TotalDeposited,
    TotalBorrowed,
    InterestRateConfig,
    InterestIndices,
}

// ── Initialization ────────────────────────────────────────────────────────────

pub fn is_initialized(env: &Env) -> bool {
    env.storage().instance().has(&DataKey::Initialized)
}

pub fn set_initialized(env: &Env) {
    env.storage().instance().set(&DataKey::Initialized, &true);
}

// ── Admin ─────────────────────────────────────────────────────────────────────

#[allow(dead_code)]
pub fn get_admin(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Admin).unwrap()
}

pub fn set_admin(env: &Env, admin: &Address) {
    env.storage().instance().set(&DataKey::Admin, admin);
}

// ── User positions ────────────────────────────────────────────────────────────

pub fn get_position(env: &Env, user: &Address) -> UserPosition {
    env.storage()
        .persistent()
        .get(&DataKey::Position(user.clone()))
        .unwrap_or(UserPosition {
            deposited: 0,
            borrowed: 0,
            last_updated: env.ledger().timestamp(),
            credit_score: 0,
            borrow_index: 1_000_000_000_000_000_000,
        })
}

pub fn set_position(env: &Env, user: &Address, position: &UserPosition) {
    env.storage()
        .persistent()
        .set(&DataKey::Position(user.clone()), position);
}

// ── Pool totals ───────────────────────────────────────────────────────────────

pub fn get_total_deposited(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalDeposited)
        .unwrap_or(0)
}

pub fn set_total_deposited(env: &Env, amount: i128) {
    env.storage()
        .instance()
        .set(&DataKey::TotalDeposited, &amount);
}

pub fn get_total_borrowed(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalBorrowed)
        .unwrap_or(0)
}

pub fn set_total_borrowed(env: &Env, amount: i128) {
    env.storage()
        .instance()
        .set(&DataKey::TotalBorrowed, &amount);
}

pub fn get_interest_rate_config(env: &Env) -> InterestRateConfig {
    env.storage().instance().get(&DataKey::InterestRateConfig).unwrap_or(
        InterestRateConfig {
            base_rate_bps: 0,
            optimal_utilization_bps: 8_000,
            slope_1_bps: 1_000,
            slope_2_bps: 4_000,
            max_rate_bps: 10_000,
        },
    )
}

pub fn set_interest_rate_config(env: &Env, config: &InterestRateConfig) {
    env.storage()
        .instance()
        .set(&DataKey::InterestRateConfig, config);
}

pub fn get_interest_indices(env: &Env) -> InterestIndices {
    env.storage().instance().get(&DataKey::InterestIndices).unwrap_or(
        InterestIndices {
            borrow_index: 1_000_000_000_000_000_000,
            liquidity_index: 1_000_000_000_000_000_000,
            last_accrual_timestamp: env.ledger().timestamp(),
        },
    )
}

pub fn set_interest_indices(env: &Env, indices: &InterestIndices) {
    env.storage()
        .instance()
        .set(&DataKey::InterestIndices, indices);
}
