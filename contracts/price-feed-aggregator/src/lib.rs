// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

//! # Price Feed Aggregator Contract
//!
//! Combines prices from multiple on-chain reporters into a single reliable
//! price for a given asset pair (e.g. "XLM/USD").
//!
//! Aggregation requires the median of at least three distinct reporters.
//! Configure positive inclusive price bounds before submitting rounds.
//!
//! ## Security
//! - Only the designated `reporter` of each source may update its price.
//! - Stale prices (older than `max_price_age`) are excluded from aggregation.
//! - Outlier detection rejects prices deviating > `outlier_bps` from the median.
//! - Circuit breaker rejects a price update that moves a source by > `circuit_breaker_bps`.
//! - Admin-controlled emergency pause.

#![no_std]
// Preserve the existing initialize ABI and the SDK-generated client signatures.
#![allow(clippy::too_many_arguments)]

mod storage;
mod test;
mod types;

use soroban_sdk::{contract, contractimpl, symbol_short, vec, Address, Env, String, Vec};

use crate::storage::*;
use crate::types::{
    AggregatedPrice, AggregatedPriceWithStats, AggregationStrategy, Error, PriceBounds, PriceSource,
};

const MAX_SOURCES: u32 = 32;
const MIN_SOURCES: u32 = 3;
const REPUTATION_BASE: u32 = 10_000;
const REPUTATION_MIN: u32 = 1_000;
const REPUTATION_MAX: u32 = 20_000;
const MAD_CONSISTENCY_NUM: i128 = 14_826; // 1.4826 * 10_000
const MAD_SCALE: i128 = 10_000;

#[contract]
pub struct PriceFeedAggregator;

#[contractimpl]
impl PriceFeedAggregator {
    // ── Initialisation ────────────────────────────────────────────────────────

    /// Initialise the contract (callable once).
    ///
    /// * `asset`              – human-readable asset label, e.g. "XLM/USD"
    /// * `decimals`           – price scaling factor (default 7 → prices are × 10^7)
    /// * `max_price_age`      – seconds before a price is stale (default 3600)
    /// * `outlier_bps`        – outlier rejection threshold in bps (default 2000 = 20%)
    /// * `circuit_breaker_bps`– max single-update swing per source in bps (default 3000)
    /// * `strategy`           – aggregation strategy (default Median)
    pub fn initialize(
        env: Env,
        admin: Address,
        asset: String,
        decimals: Option<u32>,
        max_price_age: Option<u64>,
        outlier_bps: Option<u32>,
        circuit_breaker_bps: Option<u32>,
        strategy: Option<AggregationStrategy>,
    ) -> Result<(), Error> {
        if is_initialized(&env) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        validate_config(
            max_price_age.unwrap_or(3600),
            strategy.unwrap_or(AggregationStrategy::Median),
        )?;
        if outlier_bps.is_some_and(|bps| bps == 0 || bps > 10_000)
            || circuit_breaker_bps.is_some_and(|bps| bps == 0 || bps > 10_000)
        {
            return Err(Error::InvalidParameter);
        }
        set_admin(&env, &admin);
        env.storage()
            .instance()
            .set(&crate::types::InstanceKey::Asset, &asset);
        if let Some(d) = decimals {
            set_decimals(&env, d);
        }
        if let Some(a) = max_price_age {
            set_max_price_age(&env, a);
        }
        if let Some(o) = outlier_bps {
            set_outlier_bps(&env, o);
        }
        if let Some(c) = circuit_breaker_bps {
            set_circuit_breaker_bps(&env, c);
        }
        if let Some(s) = strategy {
            set_strategy(&env, s);
        }
        env.events()
            .publish((symbol_short!("init"),), (admin, asset));
        Ok(())
    }

    // ── Admin: pause / unpause ────────────────────────────────────────────────

    pub fn pause(env: Env, admin: Address) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        set_paused(&env, true);
        env.events().publish((symbol_short!("paused"),), admin);
        Ok(())
    }

    pub fn unpause(env: Env, admin: Address) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        set_paused(&env, false);
        env.events().publish((symbol_short!("unpaused"),), admin);
        Ok(())
    }

    // ── Source management ─────────────────────────────────────────────────────

    /// Register a new price source. Returns the assigned source ID.
    pub fn add_source(
        env: Env,
        admin: Address,
        reporter: Address,
        description: String,
        weight: Option<u32>,
    ) -> Result<u32, Error> {
        ensure_initialized(&env)?;
        not_paused(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        let w = weight.unwrap_or(1);
        if w == 0 || w > 100 {
            return Err(Error::InvalidWeight);
        }
        let id = get_source_count(&env);
        if id >= MAX_SOURCES {
            return Err(Error::MaxSourcesReached);
        }
        for existing_id in 0..id {
            if let Ok(existing) = get_source(&env, existing_id) {
                if existing.active && existing.reporter == reporter {
                    return Err(Error::DuplicateReporter);
                }
            }
        }
        let source = PriceSource {
            reporter: reporter.clone(),
            description,
            weight: w,
            last_price: 0,
            last_updated: 0,
            active: true,
        };
        set_source(&env, id, &source);
        set_source_count(&env, id + 1);
        env.events()
            .publish((symbol_short!("srcadd"),), (id, reporter));
        Ok(id)
    }

    /// Deactivate a price source (non-destructive).
    pub fn remove_source(env: Env, admin: Address, source_id: u32) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        let mut source = get_source(&env, source_id)?;
        source.active = false;
        set_source(&env, source_id, &source);
        env.events().publish((symbol_short!("srcrm"),), source_id);
        Ok(())
    }

    /// Update the weight of a source (1–100).
    pub fn set_weight(env: Env, admin: Address, source_id: u32, weight: u32) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        if weight == 0 || weight > 100 {
            return Err(Error::InvalidWeight);
        }
        let mut source = get_source(&env, source_id)?;
        source.weight = weight;
        set_source(&env, source_id, &source);
        Ok(())
    }

    // ── Price updates ─────────────────────────────────────────────────────────

    /// Submit a new price for a specific source.
    ///
    /// Only the `reporter` registered for that source may call this.
    /// Rejected if:
    /// - contract is paused
    /// - source is inactive
    /// - `price` ≤ 0
    /// - price swing exceeds `circuit_breaker_bps` (relative to the previous price)
    pub fn update_price(
        env: Env,
        reporter: Address,
        source_id: u32,
        price: i128,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        not_paused(&env)?;
        reporter.require_auth();

        validate_price(price, &get_price_bounds(&env)?)?;
        let mut source = get_source(&env, source_id)?;
        if !source.active {
            return Err(Error::SourceInactive);
        }
        if source.reporter != reporter {
            return Err(Error::Unauthorized);
        }

        // Circuit-breaker check (skip when no previous price yet)
        if source.last_price > 0 {
            let cb_bps = get_circuit_breaker_bps(&env);
            if exceeds_deviation(price, source.last_price, cb_bps) {
                return Err(Error::CircuitBreakerTripped);
            }
        }

        source.last_price = price;
        source.last_updated = env.ledger().timestamp();
        set_source(&env, source_id, &source);

        env.events()
            .publish((symbol_short!("priceupd"),), (source_id, price));
        Ok(())
    }

    /// Submit a price report with an explicit observation timestamp.
    /// Rejects prints older than `max_price_age` (staleness bound) or in the future.
    pub fn update_price_with_timestamp(
        env: Env,
        reporter: Address,
        source_id: u32,
        price: i128,
        reported_at: u64,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        not_paused(&env)?;
        reporter.require_auth();

        let now = env.ledger().timestamp();
        if !is_fresh(now, reported_at, get_max_price_age(&env)) {
            return Err(Error::StalePrice);
        }

        validate_price(price, &get_price_bounds(&env)?)?;
        let mut source = get_source(&env, source_id)?;
        if !source.active {
            return Err(Error::SourceInactive);
        }
        if source.reporter != reporter {
            return Err(Error::Unauthorized);
        }

        if source.last_price > 0 {
            let cb_bps = get_circuit_breaker_bps(&env);
            if exceeds_deviation(price, source.last_price, cb_bps) {
                return Err(Error::CircuitBreakerTripped);
            }
        }

        source.last_price = price;
        source.last_updated = reported_at;
        set_source(&env, source_id, &source);

        env.events()
            .publish((symbol_short!("priceupd"),), (source_id, price));
        Ok(())
    }

    // ── Price reads ───────────────────────────────────────────────────────────

    /// Get a fresh, positive, in-band price and metadata for an active source.
    pub fn get_price(env: Env, source_id: u32) -> Result<PriceSource, Error> {
        ensure_initialized(&env)?;
        not_paused(&env)?;
        let source = get_source(&env, source_id)?;
        if !source.active {
            return Err(Error::SourceInactive);
        }
        validate_price(source.last_price, &get_price_bounds(&env)?)?;
        if !is_fresh(
            env.ledger().timestamp(),
            source.last_updated,
            get_max_price_age(&env),
        ) {
            return Err(Error::StalePrice);
        }
        Ok(source)
    }

    /// Aggregate all active, non-stale prices into a single value.
    ///
    /// Applies MAD-based outlier rejection (k-sigma) plus `outlier_bps` bounds,
    /// requires at least `min_quorum` (>= 3) distinct fresh reporters, and
    /// returns the reputation-weighted median and conservative timestamp.
    pub fn get_aggregated_price(env: Env) -> Result<AggregatedPrice, Error> {
        let stats = Self::get_aggregated_price_with_stats(env)?;
        Ok(AggregatedPrice {
            price: stats.price,
            num_sources: stats.num_sources,
            timestamp: stats.timestamp,
        })
    }

    /// Aggregate all active, non-stale prices and return dispersion statistics (IQR, MAD).
    pub fn get_aggregated_price_with_stats(env: Env) -> Result<AggregatedPriceWithStats, Error> {
        let (stats, _, _) = compute_round(&env)?;
        Ok(stats)
    }

    /// Publish an aggregated round, updating decaying reporter reputations based
    /// on accuracy relative to the MAD-filtered consensus, and emit a `pricepub` event
    /// carrying both the consensus price and IQR dispersion.
    pub fn publish_round(env: Env) -> Result<AggregatedPriceWithStats, Error> {
        let (stats, accepted_ids, rejected_ids) = compute_round(&env)?;
        for id in accepted_ids.iter() {
            update_reporter_reputation(&env, id, true);
        }
        for id in rejected_ids.iter() {
            update_reporter_reputation(&env, id, false);
        }
        env.events().publish(
            (symbol_short!("pricepub"),),
            (stats.price, stats.iqr, stats.num_sources, stats.timestamp),
        );
        Ok(stats)
    }

    // ── Admin: config setters ─────────────────────────────────────────────────

    pub fn set_strategy(
        env: Env,
        admin: Address,
        strategy: AggregationStrategy,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        validate_config(get_max_price_age(&env), strategy)?;
        set_strategy(&env, strategy);
        Ok(())
    }

    pub fn set_max_price_age(env: Env, admin: Address, max_age: u64) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        if max_age == 0 || max_age > 3600 {
            return Err(Error::InvalidParameter);
        }
        set_max_price_age(&env, max_age);
        Ok(())
    }

    /// Configure inclusive limits in this feed's price scale before submitting prices.
    pub fn set_price_bounds(env: Env, admin: Address, min: i128, max: i128) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        if min <= 0 || max < min {
            return Err(Error::InvalidParameter);
        }
        set_price_bounds(&env, &PriceBounds { min, max });
        Ok(())
    }

    pub fn set_outlier_bps(env: Env, admin: Address, bps: u32) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        if bps == 0 || bps > 10_000 {
            return Err(Error::InvalidParameter);
        }
        set_outlier_bps(&env, bps);
        Ok(())
    }

    pub fn set_circuit_breaker_bps(env: Env, admin: Address, bps: u32) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        if bps == 0 || bps > 10_000 {
            return Err(Error::InvalidParameter);
        }
        set_circuit_breaker_bps(&env, bps);
        Ok(())
    }

    /// Set the MAD k-sigma multiplier scaled by 10_000 (e.g. 30_000 = 3.0 sigma).
    pub fn set_mad_k_bps(env: Env, admin: Address, k_bps: u32) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        if k_bps == 0 {
            return Err(Error::InvalidParameter);
        }
        set_mad_k_bps(&env, k_bps);
        Ok(())
    }

    /// Set minimum quorum of fresh non-outlier reporters (must be >= 3).
    pub fn set_min_quorum(env: Env, admin: Address, quorum: u32) -> Result<(), Error> {
        ensure_initialized(&env)?;
        admin.require_auth();
        require_admin(&env, &admin)?;
        if quorum < MIN_SOURCES || quorum > MAX_SOURCES {
            return Err(Error::InvalidParameter);
        }
        set_min_quorum(&env, quorum);
        Ok(())
    }

    pub fn get_reputation(env: Env, source_id: u32) -> u32 {
        get_reputation(&env, source_id)
    }

    // ── Read-only config ──────────────────────────────────────────────────────

    pub fn get_source_count(env: Env) -> u32 {
        get_source_count(&env)
    }

    pub fn get_admin(env: Env) -> Result<Address, Error> {
        get_admin(&env)
    }

    pub fn is_paused(env: Env) -> bool {
        is_paused(&env)
    }
}

// ── Private helpers ───────────────────────────────────────────────────────────

fn ensure_initialized(env: &Env) -> Result<(), Error> {
    if !is_initialized(env) {
        return Err(Error::NotInitialized);
    }
    Ok(())
}

fn not_paused(env: &Env) -> Result<(), Error> {
    if is_paused(env) {
        return Err(Error::ContractPaused);
    }
    Ok(())
}

fn require_admin(env: &Env, caller: &Address) -> Result<(), Error> {
    if get_admin(env)? != *caller {
        return Err(Error::Unauthorized);
    }
    Ok(())
}

fn abs_diff(a: i128, b: i128) -> i128 {
    if a > b {
        a - b
    } else {
        b - a
    }
}

/// In-place insertion sort (small N, no_std safe). Uses u32 indices (soroban Vec::len returns u32).
fn sort_vec(v: &mut Vec<i128>) {
    let n = v.len();
    let mut i: u32 = 1;
    while i < n {
        let key = v.get(i).unwrap();
        let mut j = i;
        while j > 0 && v.get(j - 1).unwrap() > key {
            let prev = v.get(j - 1).unwrap();
            v.set(j, prev);
            j -= 1;
        }
        v.set(j, key);
        i += 1;
    }
}

fn median(prices: &Vec<i128>) -> i128 {
    let mut sorted = prices.clone();
    sort_vec(&mut sorted);
    let n = sorted.len();
    if n % 2 == 1 {
        sorted.get(n / 2).unwrap()
    } else {
        let lo = sorted.get(n / 2 - 1).unwrap();
        let hi = sorted.get(n / 2).unwrap();
        lo + (hi - lo) / 2
    }
}

fn validate_config(max_age: u64, strategy: AggregationStrategy) -> Result<(), Error> {
    if max_age == 0 || max_age > 3600 || strategy != AggregationStrategy::Median {
        return Err(Error::InvalidParameter);
    }
    Ok(())
}

fn validate_price(price: i128, bounds: &PriceBounds) -> Result<(), Error> {
    if price <= 0 {
        return Err(Error::InvalidPrice);
    }
    if price < bounds.min || price > bounds.max {
        return Err(Error::PriceOutOfBounds);
    }
    Ok(())
}

fn is_fresh(now: u64, timestamp: u64, max_age: u64) -> bool {
    now.checked_sub(timestamp).is_some_and(|age| age <= max_age)
}

// Positive validated prices: avoid overflowing price * 10_000, even at i128::MAX.
fn exceeds_deviation(price: i128, reference: i128, bps: u32) -> bool {
    let bps = bps.min(10_000) as i128;
    let allowed = (reference / 10_000) * bps + (reference % 10_000) * bps / 10_000;
    abs_diff(price, reference) > allowed
}

fn mad_of(env: &Env, prices: &Vec<i128>, med: i128) -> i128 {
    let mut devs: Vec<i128> = vec![env];
    for p in prices.iter() {
        devs.push_back(abs_diff(p, med));
    }
    median(&devs)
}

fn exceeds_mad_threshold(price: i128, med: i128, mad: i128, k_bps: u32) -> bool {
    if mad == 0 {
        return false;
    }
    // sigma ~= 1.4826 * mad; limit = (mad * 14_826 / 10_000) * k_bps / 10_000
    let sigma = (mad / MAD_SCALE) * MAD_CONSISTENCY_NUM
        + (mad % MAD_SCALE) * MAD_CONSISTENCY_NUM / MAD_SCALE;
    let k = k_bps as i128;
    let limit = (sigma / MAD_SCALE) * k + (sigma % MAD_SCALE) * k / MAD_SCALE;
    abs_diff(price, med) > limit
}

fn iqr_of(prices: &Vec<i128>) -> i128 {
    let n = prices.len();
    if n < 2 {
        return 0;
    }
    let mut sorted = prices.clone();
    sort_vec(&mut sorted);
    let q25 = sorted.get(n / 4).unwrap();
    let q75 = sorted.get((3 * n) / 4).unwrap();
    q75 - q25
}

fn weighted_median(prices: &Vec<i128>, weights: &Vec<u64>) -> i128 {
    let n = prices.len();
    if n == 1 {
        return prices.get(0).unwrap();
    }
    // Sort indices by price (insertion sort, small N <= 32)
    let mut idx_prices = prices.clone();
    let mut idx_weights = weights.clone();
    let mut i: u32 = 1;
    while i < n {
        let kp = idx_prices.get(i).unwrap();
        let kw = idx_weights.get(i).unwrap();
        let mut j = i;
        while j > 0 && idx_prices.get(j - 1).unwrap() > kp {
            let pp = idx_prices.get(j - 1).unwrap();
            let pw = idx_weights.get(j - 1).unwrap();
            idx_prices.set(j, pp);
            idx_weights.set(j, pw);
            j -= 1;
        }
        idx_prices.set(j, kp);
        idx_weights.set(j, kw);
        i += 1;
    }

    let mut total_w: u128 = 0;
    for w in idx_weights.iter() {
        total_w += w as u128;
    }
    if total_w == 0 {
        return median(&idx_prices);
    }

    let half = total_w / 2;
    let mut cum: u128 = 0;
    for k in 0..n {
        cum += idx_weights.get(k).unwrap() as u128;
        if cum * 2 == total_w && k + 1 < n {
            let lo = idx_prices.get(k).unwrap();
            let hi = idx_prices.get(k + 1).unwrap();
            return lo + (hi - lo) / 2;
        }
        if cum > half {
            return idx_prices.get(k).unwrap();
        }
    }
    idx_prices.get(n - 1).unwrap()
}

fn update_reporter_reputation(env: &Env, source_id: u32, accurate: bool) {
    let cur = get_reputation(env, source_id) as u64;
    // Exponential decay toward baseline (10% decay per round)
    let decayed = (cur * 9 + REPUTATION_BASE as u64) / 10;
    let updated = if accurate {
        (decayed + 500).min(REPUTATION_MAX as u64)
    } else {
        decayed.saturating_sub(2_000).max(REPUTATION_MIN as u64)
    };
    set_reputation(env, source_id, updated as u32);
}

fn compute_round(env: &Env) -> Result<(AggregatedPriceWithStats, Vec<u32>, Vec<u32>), Error> {
    ensure_initialized(env)?;
    not_paused(env)?;
    validate_config(get_max_price_age(env), get_strategy(env))?;
    let bounds = get_price_bounds(env)?;
    let now = env.ledger().timestamp();
    let max_age = get_max_price_age(env);
    let quorum = get_min_quorum(env).max(MIN_SOURCES);

    let mut ids: Vec<u32> = vec![env];
    let mut prices: Vec<i128> = vec![env];
    let mut eff_weights: Vec<u64> = vec![env];
    let mut reporters: Vec<Address> = vec![env];
    let mut oldest = now;

    for id in 0..get_source_count(env) {
        if let Ok(src) = get_source(env, id) {
            if !src.active
                || !is_fresh(now, src.last_updated, max_age)
                || validate_price(src.last_price, &bounds).is_err()
                || reporters.contains(&src.reporter)
            {
                continue;
            }
            reporters.push_back(src.reporter);
            ids.push_back(id);
            prices.push_back(src.last_price);
            let rep = get_reputation(env, id) as u64;
            eff_weights.push_back((src.weight as u64).saturating_mul(rep));
            oldest = oldest.min(src.last_updated);
        }
    }

    if prices.len() < quorum {
        return Err(Error::InsufficientSources);
    }

    let med = median(&prices);
    let mad = mad_of(env, &prices, med);
    let k_bps = get_mad_k_bps(env);
    let outlier_bps = get_outlier_bps(env);

    let mut filtered_prices: Vec<i128> = vec![env];
    let mut filtered_weights: Vec<u64> = vec![env];
    let mut accepted_ids: Vec<u32> = vec![env];
    let mut rejected_ids: Vec<u32> = vec![env];

    for i in 0..prices.len() {
        let p = prices.get(i).unwrap();
        let id = ids.get(i).unwrap();
        let w = eff_weights.get(i).unwrap();
        let is_outlier =
            exceeds_deviation(p, med, outlier_bps) || exceeds_mad_threshold(p, med, mad, k_bps);
        if is_outlier {
            rejected_ids.push_back(id);
        } else {
            filtered_prices.push_back(p);
            filtered_weights.push_back(w);
            accepted_ids.push_back(id);
        }
    }

    if filtered_prices.len() < quorum {
        return Err(Error::InsufficientSources);
    }

    let num_sources = filtered_prices.len();
    let price = weighted_median(&filtered_prices, &filtered_weights);
    let iqr = iqr_of(&filtered_prices);

    Ok((
        AggregatedPriceWithStats {
            price,
            iqr,
            mad,
            num_sources,
            timestamp: oldest,
        },
        accepted_ids,
        rejected_ids,
    ))
}
