// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

use soroban_sdk::{Address, Env};

use crate::types::{AggregationStrategy, DataKey, Error, InstanceKey, PriceBounds, PriceSource};

// ── Instance (config) ─────────────────────────────────────────────────────────

pub fn is_initialized(env: &Env) -> bool {
    env.storage().instance().has(&InstanceKey::Admin)
}
pub fn set_admin(env: &Env, a: &Address) {
    env.storage().instance().set(&InstanceKey::Admin, a);
}
pub fn get_admin(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&InstanceKey::Admin)
        .ok_or(Error::NotInitialized)
}

pub fn is_paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&InstanceKey::Paused)
        .unwrap_or(false)
}
pub fn set_paused(env: &Env, v: bool) {
    env.storage().instance().set(&InstanceKey::Paused, &v);
}

pub fn get_source_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&InstanceKey::SourceCount)
        .unwrap_or(0)
}
pub fn set_source_count(env: &Env, v: u32) {
    env.storage().instance().set(&InstanceKey::SourceCount, &v);
}

pub fn set_decimals(env: &Env, v: u32) {
    env.storage().instance().set(&InstanceKey::Decimals, &v);
}

pub fn get_max_price_age(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&InstanceKey::MaxPriceAge)
        .unwrap_or(3600u64)
        .min(3600)
}
pub fn set_max_price_age(env: &Env, v: u64) {
    env.storage().instance().set(&InstanceKey::MaxPriceAge, &v);
}

pub fn get_outlier_bps(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&InstanceKey::OutlierBps)
        .unwrap_or(2000)
}
pub fn set_outlier_bps(env: &Env, v: u32) {
    env.storage().instance().set(&InstanceKey::OutlierBps, &v);
}

pub fn get_strategy(env: &Env) -> AggregationStrategy {
    env.storage()
        .instance()
        .get(&InstanceKey::Strategy)
        .unwrap_or(AggregationStrategy::Median)
}
pub fn set_strategy(env: &Env, v: AggregationStrategy) {
    env.storage().instance().set(&InstanceKey::Strategy, &v);
}

pub fn get_circuit_breaker_bps(env: &Env) -> u32 {
    // Default: 3000 bps = 30% max single-update swing
    env.storage()
        .instance()
        .get(&InstanceKey::CircuitBreakerBps)
        .unwrap_or(3000)
}
pub fn set_circuit_breaker_bps(env: &Env, v: u32) {
    env.storage()
        .instance()
        .set(&InstanceKey::CircuitBreakerBps, &v);
}

// ── Persistent (source data) ──────────────────────────────────────────────────

pub fn set_source(env: &Env, id: u32, s: &PriceSource) {
    env.storage().persistent().set(&DataKey::Source(id), s);
}
pub fn get_source(env: &Env, id: u32) -> Result<PriceSource, Error> {
    env.storage()
        .persistent()
        .get(&DataKey::Source(id))
        .ok_or(Error::SourceNotFound)
}

pub fn get_price_bounds(env: &Env) -> Result<PriceBounds, Error> {
    env.storage()
        .instance()
        .get(&InstanceKey::PriceBounds)
        .ok_or(Error::PriceBoundsNotSet)
}

pub fn set_price_bounds(env: &Env, bounds: &PriceBounds) {
    env.storage()
        .instance()
        .set(&InstanceKey::PriceBounds, bounds);
}

pub fn get_mad_k_bps(env: &Env) -> u32 {
    // Default: 30_000 = 3.0 sigma
    env.storage()
        .instance()
        .get(&InstanceKey::MadKBps)
        .unwrap_or(30_000)
}

pub fn set_mad_k_bps(env: &Env, v: u32) {
    env.storage().instance().set(&InstanceKey::MadKBps, &v);
}

pub fn get_min_quorum(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&InstanceKey::MinQuorum)
        .unwrap_or(3)
}

pub fn set_min_quorum(env: &Env, v: u32) {
    env.storage().instance().set(&InstanceKey::MinQuorum, &v);
}

pub fn get_reputation(env: &Env, id: u32) -> u32 {
    env.storage()
        .persistent()
        .get(&DataKey::Reputation(id))
        .unwrap_or(10_000)
}

pub fn set_reputation(env: &Env, id: u32, rep: u32) {
    env.storage()
        .persistent()
        .set(&DataKey::Reputation(id), &rep);
}
