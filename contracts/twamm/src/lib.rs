// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

//! # TWAMM – Time-Weighted Average Market Maker
//!
//! Breaks large orders into an infinite stream of infinitesimally-small
//! sub-orders executed at every ledger close, smoothing slippage and
//! eliminating MEV front-running on institutional-scale swaps.
//!
//! ## Design
//!
//! ### AMM pool
//! Constant-product invariant: `reserve_a * reserve_b = k`.
//! Spot swaps (non-TWAMM) are settled immediately using the classic formula.
//!
//! ### Piecewise-linear execution (virtual orders)
//! Active TWAMM orders are collected into two *aggregate* sell-rate
//! accumulators: `rate_a` (tokens A sold per ledger) and `rate_b` (tokens B
//! sold per ledger).  On every interaction the contract applies the
//! closed-form piecewise-linear (constant-rate) trade formula derived by
//! Paradigm (TWAMM paper, 2021):
//!
//! ```text
//! Given reserves (X, Y), sell-rates (a, b) over Δt ledgers:
//!
//!   k  = X * Y
//!   c  = sqrt(a / b)              (asymptotic exchange rate)
//!   p  = sqrt(a * b)              (geometric mean rate)
//!   e  = exp(-2 * p * Δt / sqrt(k))
//!
//!   X' = sqrt(k) * (1/c) * (X/sqrt(k) + (1-e)*(c/2 - Y/(2*sqrt(k)*c)))
//!   Y' = sqrt(k) * c   * (Y/sqrt(k)*c + (1-e)*(1/2 - X*c/(2*sqrt(k))))
//! ```
//!
//! For small Δt the exponential is approximated to avoid overflow.
//! Because Soroban lacks `f64`, all arithmetic is fixed-point (18 decimals,
//! stored as `i128`).
//!
//! ### Lazy evaluation
//! Pool state is **not** updated on every ledger.  The `last_updated_ledger`
//! field tracks when the virtual order pool was last settled.  Any call that
//! reads or mutates the pool first triggers `_apply_virtual_orders` to catch
//! up, paying only for the ledgers actually elapsed since the last touch.
//!
//! ### Order lifecycle
//! ```
//! submit_order → [ Active ] ──cancel──> [ Cancelled ]
//!                    │ (duration_ledgers pass)
//!                    └──────────────────> [ Completed ]
//! ```
//! Cancellation refunds the proportional unexecuted balance.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Env, Vec,
};

// ─── Fixed-point helpers (18 decimal places) ────────────────────────────────

/// One unit in fixed-point representation (1.0 == SCALE).
const SCALE: i128 = 1_000_000_000_000_000_000_i128; // 1e18
/// Smallest supported TWAMM order lifetime.
const MIN_ORDER_DURATION_LEDGERS: u32 = 10;

// ─── Manipulation resistance ─────────────────────────────────────────────────
//
// Each virtual slice would otherwise execute at whatever the AMM spot price is
// when the pool is next touched, so an attacker who pushes spot away and holds
// it there makes long-horizon orders trade at a manipulated price.
//
// * A geometric-mean TWAP oracle accumulates log2(price) once per ledger,
//   recording the price that held *before* the ledger's first interaction, so
//   a spike placed and reversed inside one ledger never enters the average and
//   a spike held for one ledger is weighted 1 / TWAP_WINDOW_LEDGERS.
// * When spot deviates from the TWAP by more than DEVIATION_BAND_BPS, the
//   slices of the side the deviation hurts are held back (deferred) instead of
//   executing at the manipulated price. Deferred flow executes once spot is
//   back inside the band.
// * A swap that pushes spot further outside the band while orders are active
//   pays an extra MANIPULATION_FEE_BPS, credited pro-rata to the active
//   orders. Swaps that move spot back toward the TWAP pay nothing extra.

/// Ledgers the TWAP oracle averages over.
pub const TWAP_WINDOW_LEDGERS: u32 = 30;
/// Observations kept in the oracle ring buffer.
const MAX_OBSERVATIONS: u32 = 64;
/// Spot/TWAP deviation, in basis points, treated as manipulation.
pub const DEVIATION_BAND_BPS: i128 = 200;
/// Extra fee, in basis points, on swaps that leave spot outside the band.
pub const MANIPULATION_FEE_BPS: i128 = 100;

/// Integer square root via Newton's method (returns floor(sqrt(n))).
fn isqrt(n: i128) -> i128 {
    if n <= 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Fixed-point multiply: (a * b) / SCALE, with saturation to avoid overflow.
fn fp_mul(a: i128, b: i128) -> i128 {
    // Use i128 with intermediate i128 arithmetic; cap at i64::MAX to be safe.
    // a and b are at most ~1e36 before divide, which fits i128 (max ~1.7e38).
    let result = a.saturating_mul(b) / SCALE;
    result
}

/// Fixed-point divide: (a * SCALE) / b.
fn fp_div(a: i128, b: i128) -> i128 {
    if b == 0 {
        return 0;
    }
    a.saturating_mul(SCALE) / b
}

/// Fixed-point sqrt: returns sqrt(a) where a is in fixed-point (18 decimals).
/// Result is also in fixed-point.
fn fp_mul_checked(a: i128, b: i128) -> Result<i128, Error> {
    mul_div(a, b, SCALE)
}

/// Fixed-point divide that rejects zero denominators and overflowing results.
fn fp_div_checked(a: i128, b: i128) -> Result<i128, Error> {
    if b == 0 {
        return Err(Error::Overflow);
    }
    mul_div(a, SCALE, b)
}

/// Fixed-point square root that rejects overflowing results.
fn fp_sqrt_checked(a: i128) -> Result<i128, Error> {
    if a <= 0 {
        return Ok(0);
    }
    match a.checked_mul(SCALE) {
        Some(scaled) => Ok(isqrt(scaled)),
        // sqrt(a * 1e18) = sqrt(a) * 1e9 when a * 1e18 does not fit.
        None => isqrt(a).checked_mul(1_000_000_000).ok_or(Error::Overflow),
    }
}

/// 128 × 128 → 256-bit unsigned multiply, as (high, low).
fn mul_u128_wide(a: u128, b: u128) -> (u128, u128) {
    const MASK: u128 = u64::MAX as u128;
    let (a1, a0) = (a >> 64, a & MASK);
    let (b1, b0) = (b >> 64, b & MASK);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 64) + (p01 & MASK) + (p10 & MASK);
    let lo = (p00 & MASK) | (mid << 64);
    let hi = p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64);
    (hi, lo)
}

/// (hi:lo) / d for a 256-bit dividend, or None if the quotient exceeds u128.
fn div_u256_by_u128(hi: u128, lo: u128, d: u128) -> Option<u128> {
    if hi >= d {
        return None;
    }
    let mut rem = hi;
    let mut quotient: u128 = 0;
    for i in (0..128).rev() {
        let carry = rem >> 127;
        rem = (rem << 1) | ((lo >> i) & 1);
        quotient <<= 1;
        if carry == 1 || rem >= d {
            rem = rem.wrapping_sub(d);
            quotient |= 1;
        }
    }
    Some(quotient)
}

/// a × b / d with a 256-bit intermediate, truncating toward zero. Errors only
/// when d is zero or the result does not fit in i128.
fn mul_div(a: i128, b: i128, d: i128) -> Result<i128, Error> {
    if d == 0 {
        return Err(Error::Overflow);
    }
    let negative = (a < 0) ^ (b < 0) ^ (d < 0);
    let (hi, lo) = mul_u128_wide(a.unsigned_abs(), b.unsigned_abs());
    let q = div_u256_by_u128(hi, lo, d.unsigned_abs()).ok_or(Error::Overflow)?;
    if q > i128::MAX as u128 {
        return Err(Error::Overflow);
    }
    Ok(if negative { -(q as i128) } else { q as i128 })
}

fn fp_sqrt(a: i128) -> i128 {
    if a <= 0 {
        return 0;
    }
    // sqrt(a * SCALE^0) where a is already scaled:
    // result = sqrt(a) in raw, * SCALE / sqrt(SCALE) = sqrt(a * SCALE)
    isqrt(a.saturating_mul(SCALE))
}

/// Taylor-series approximation of e^(-x) for small x (fixed-point).
/// Uses 6 terms: 1 - x + x²/2! - x³/3! + x⁴/4! - x⁵/5!
fn fp_exp_neg(x: i128) -> i128 {
    // Clamp to avoid divergence; for x >= 20 the result is ~0.
    if x >= 20 * SCALE {
        return 0;
    }
    let x2 = fp_mul(x, x);
    let x3 = fp_mul(x2, x);
    let x4 = fp_mul(x3, x);
    let x5 = fp_mul(x4, x);

    let term1 = x;
    let term2 = x2 / 2;
    let term3 = x3 / 6;
    let term4 = x4 / 24;
    let term5 = x5 / 120;

    (SCALE - term1 + term2 - term3 + term4 - term5).clamp(0, SCALE)
}

/// Fixed-point log2: log2(x) for x > 0, both 18-decimal fixed-point.
fn fp_log2(x: i128) -> Result<i128, Error> {
    if x <= 0 {
        return Err(Error::Overflow);
    }
    let mut result: i128 = 0;
    let mut y = x;
    while y >= 2 * SCALE {
        y /= 2;
        result += SCALE;
    }
    while y < SCALE {
        y *= 2;
        result -= SCALE;
    }
    // y is in [1, 2): extract fractional bits by repeated squaring.
    let mut bit = SCALE / 2;
    for _ in 0..48 {
        y = y * y / SCALE;
        if y >= 2 * SCALE {
            y /= 2;
            result += bit;
        }
        bit /= 2;
    }
    Ok(result)
}

/// Fixed-point 2^z, 18-decimal fixed-point in and out.
fn fp_exp2(z: i128) -> Result<i128, Error> {
    let int = z.div_euclid(SCALE);
    let mut frac = z.rem_euclid(SCALE);

    // 2^frac = product of 2^(2^-i) over the set bits of frac.
    let mut result = SCALE;
    let mut root = 2 * SCALE;
    for _ in 0..48 {
        root = fp_sqrt(root);
        frac *= 2;
        if frac >= SCALE {
            frac -= SCALE;
            result = fp_mul_checked(result, root)?;
        }
    }

    if int >= 0 {
        if int > 100 {
            return Err(Error::Overflow);
        }
        result.checked_mul(1i128 << int).ok_or(Error::Overflow)
    } else if int < -100 {
        Ok(0)
    } else {
        Ok(result >> (-int))
    }
}

// ─── Storage key types ───────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Pool,
    OrderSeq,
    Order(u64),
    Paused,
    /// TWAP oracle ring buffer (`Vec<Observation>`, oldest first).
    Observations,
    /// Virtual-order flow held back while spot was outside the band, as
    /// fixed-point `(token A, token B)`.
    Deferred,
    /// Manipulation-fee credit owed to an order, as raw `(token A, token B)`.
    Rebate(u64),
}

/// One TWAP oracle observation: cumulative log2(spot) × ledgers up to `ledger`.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub ledger: u32,
    pub cum_log2_price: i128,
}

/// Where spot sits relative to the TWAP band.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Deviation {
    Within,
    /// Spot is below the band: token A is artificially cheap.
    Below,
    /// Spot is above the band: token A is artificially expensive.
    Above,
}

// ─── Shared types ────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub enum OrderStatus {
    Active,
    Completed,
    Cancelled,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct TwammOrder {
    /// Unique order ID.
    pub id: u64,
    /// Address that submitted the order.
    pub owner: Address,
    /// Token being sold (true = A, false = B).
    pub sell_a: bool,
    /// Total amount deposited for this order (raw i128 token units).
    pub total_amount: i128,
    /// Amount already executed (filled by virtual order settlement).
    pub executed_amount: i128,
    /// Sell rate per ledger (total_amount / duration_ledgers), fixed-point.
    pub rate_per_ledger: i128,
    /// Ledger number when the order was submitted.
    pub start_ledger: u32,
    /// Ledger number when the order expires.
    pub end_ledger: u32,
    /// Current status.
    pub status: OrderStatus,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct PoolState {
    /// Reserve of token A (raw i128, not fixed-point).
    pub reserve_a: i128,
    /// Reserve of token B (raw i128, not fixed-point).
    pub reserve_b: i128,
    /// LP fee in basis points (e.g. 30 = 0.30%).
    pub fee_bps: u32,
    /// Admin address (can adjust fees and pause).
    pub admin: Address,
    /// Ledger at which virtual orders were last settled.
    pub last_updated_ledger: u32,
    /// Aggregate sell-rate of A→B orders currently active (fixed-point / ledger).
    pub agg_rate_a: i128,
    /// Aggregate sell-rate of B→A orders currently active (fixed-point / ledger).
    pub agg_rate_b: i128,
    /// Whether the pool is paused.
    pub paused: bool,
}

// ─── Error type ──────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    InvalidAmount = 4,
    InvalidDuration = 5,
    OrderNotFound = 6,
    OrderNotActive = 7,
    InsufficientLiquidity = 8,
    Paused = 9,
    Overflow = 10,
}

// ─── Contract struct ─────────────────────────────────────────────────────────

#[contract]
pub struct TwammContract;

// ─── Internal helpers ────────────────────────────────────────────────────────

impl TwammContract {
    fn load_pool(env: &Env) -> Result<PoolState, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Pool)
            .ok_or(Error::NotInitialized)
    }

    fn save_pool(env: &Env, pool: &PoolState) {
        env.storage().persistent().set(&DataKey::Pool, pool);
    }

    fn next_order_id(env: &Env) -> Result<u64, Error> {
        let seq: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::OrderSeq)
            .unwrap_or(0u64);
        let next = seq.checked_add(1).ok_or(Error::Overflow)?;
        env.storage().persistent().set(&DataKey::OrderSeq, &next);
        Ok(next)
    }

    fn load_order(env: &Env, id: u64) -> Result<TwammOrder, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Order(id))
            .ok_or(Error::OrderNotFound)
    }

    fn save_order(env: &Env, order: &TwammOrder) {
        env.storage()
            .persistent()
            .set(&DataKey::Order(order.id), order);
    }

    /// Apply pending virtual orders since `pool.last_updated_ledger`.
    ///
    /// This is the core lazy-evaluation function.  It advances the AMM state
    /// by settling all aggregate TWAMM flow accumulated between
    /// `last_updated_ledger` and the current ledger.
    fn apply_virtual_orders(env: &Env, pool: &mut PoolState) -> Result<(), Error> {
        let current_ledger = env.ledger().sequence();
        if current_ledger <= pool.last_updated_ledger {
            return Ok(());
        }

        // Record the price that held since the last touch before anything
        // in this ledger can move it.
        Self::record_observation(env, pool)?;

        let delta = (current_ledger - pool.last_updated_ledger) as i128;
        let (mut deferred_a, mut deferred_b) = Self::load_deferred(env);

        // If no virtual orders are active, nothing to do except advance the clock.
        if pool.agg_rate_a == 0 && pool.agg_rate_b == 0 && deferred_a == 0 && deferred_b == 0 {
            pool.last_updated_ledger = current_ledger;
            return Ok(());
        }

        // Flow accumulated over the elapsed ledgers (fixed-point tokens).
        let mut sold_a = pool.agg_rate_a.checked_mul(delta).ok_or(Error::Overflow)?;
        let mut sold_b = pool.agg_rate_b.checked_mul(delta).ok_or(Error::Overflow)?;

        // Hold back the side a manipulated spot price would hurt; release
        // deferred flow once spot is back inside the band.
        match Self::deviation(env, pool)? {
            Deviation::Below => {
                deferred_a = deferred_a.checked_add(sold_a).ok_or(Error::Overflow)?;
                sold_a = 0;
                sold_b = sold_b.checked_add(deferred_b).ok_or(Error::Overflow)?;
                deferred_b = 0;
            }
            Deviation::Above => {
                deferred_b = deferred_b.checked_add(sold_b).ok_or(Error::Overflow)?;
                sold_b = 0;
                sold_a = sold_a.checked_add(deferred_a).ok_or(Error::Overflow)?;
                deferred_a = 0;
            }
            Deviation::Within => {
                sold_a = sold_a.checked_add(deferred_a).ok_or(Error::Overflow)?;
                sold_b = sold_b.checked_add(deferred_b).ok_or(Error::Overflow)?;
                deferred_a = 0;
                deferred_b = 0;
            }
        }
        Self::save_deferred(env, deferred_a, deferred_b);
        if deferred_a > 0 || deferred_b > 0 {
            env.events().publish(
                (symbol_short!("defer"), symbol_short!("twamm")),
                (deferred_a / SCALE, deferred_b / SCALE),
            );
        }

        if sold_a == 0 && sold_b == 0 {
            pool.last_updated_ledger = current_ledger;
            return Ok(());
        }

        // Convert raw reserves to fixed-point for the math below.
        let x = pool.reserve_a.checked_mul(SCALE).ok_or(Error::Overflow)?; // A in fp
        let y = pool.reserve_b.checked_mul(SCALE).ok_or(Error::Overflow)?; // B in fp

        let k = fp_mul_checked(x, y)?; // invariant in fp²

        // Effective sell rates over the interval (fixed-point per ledger).
        let a = sold_a / delta; // rate A→B
        let b = sold_b / delta; // rate B→A

        let (new_x_fp, new_y_fp) = if sold_b == 0 || b == 0 {
            // Only A→B flow: simple one-sided linear approximation.
            let sold = sold_a;
            // dx = sold, dy = -k/x' + k/x (constant product)
            let new_x = x.checked_add(sold).ok_or(Error::Overflow)?;
            if new_x <= 0 {
                (x, y)
            } else {
                let new_y = fp_div_checked(k, new_x)?;
                (new_x, new_y)
            }
        } else if sold_a == 0 || a == 0 {
            // Only B→A flow.
            let sold = sold_b;
            let new_y = y.checked_add(sold).ok_or(Error::Overflow)?;
            if new_y <= 0 {
                (x, y)
            } else {
                let new_x = fp_div_checked(k, new_y)?;
                (new_x, new_y)
            }
        } else {
            // Both directions: piecewise-linear closed-form formula.
            // c = sqrt(a/b), p = sqrt(a*b)
            let c = fp_sqrt_checked(fp_div_checked(a, b)?)?;
            let p = fp_sqrt_checked(fp_mul_checked(a, b)?)?;

            if c == 0 || p == 0 {
                (x, y)
            } else {
                let sqrt_k = fp_sqrt_checked(k)?;
                if sqrt_k == 0 {
                    (x, y)
                } else {
                    // exponent: 2 * p * Δt / sqrt(k)
                    let exponent_numerator = p
                        .checked_mul(2)
                        .and_then(|value| value.checked_mul(delta))
                        .ok_or(Error::Overflow)?;
                    let exp_arg = fp_div_checked(exponent_numerator, sqrt_k)?;
                    let e_neg = fp_exp_neg(exp_arg); // e^(-exp_arg) in fp

                    // one_minus_e = 1 - e^(-arg)
                    let one_minus_e = SCALE - e_neg;

                    // X' = sqrt(k)/c * (x/sqrt(k) + (1-e)*(c/2 - y/(2*sqrt(k)*c)))
                    let x_over_sqrtk = fp_div_checked(x, sqrt_k)?;
                    let c_half = c / 2;
                    let y_denominator = fp_mul_checked(2 * SCALE, fp_mul_checked(sqrt_k, c)?)?;
                    let y_part = fp_div_checked(y, y_denominator)?;
                    let x_adjustment = fp_mul_checked(
                        one_minus_e,
                        c_half.checked_sub(y_part).ok_or(Error::Overflow)?,
                    )?;
                    let bracket_x = x_over_sqrtk
                        .checked_add(x_adjustment)
                        .ok_or(Error::Overflow)?;
                    let new_x = fp_mul_checked(fp_div_checked(sqrt_k, c)?, bracket_x)?;

                    // Y' = sqrt(k)*c * (y/(sqrt(k)*c) + (1-e)*(1/2 - x*c/(2*sqrt(k))))
                    let y_over_sqrtk_c = fp_div_checked(y, fp_mul_checked(sqrt_k, c)?)?;
                    let half = SCALE / 2;
                    let xc_part =
                        fp_div_checked(fp_mul_checked(x, c)?, fp_mul_checked(2 * SCALE, sqrt_k)?)?;
                    let y_adjustment = fp_mul_checked(
                        one_minus_e,
                        half.checked_sub(xc_part).ok_or(Error::Overflow)?,
                    )?;
                    let bracket_y = y_over_sqrtk_c
                        .checked_add(y_adjustment)
                        .ok_or(Error::Overflow)?;
                    let new_y = fp_mul_checked(fp_mul_checked(sqrt_k, c)?, bracket_y)?;

                    (new_x.max(SCALE), new_y.max(SCALE))
                }
            }
        };

        // Convert back from fixed-point to raw token units.
        pool.reserve_a = (new_x_fp / SCALE).max(1);
        pool.reserve_b = (new_y_fp / SCALE).max(1);
        pool.last_updated_ledger = current_ledger;
        Ok(())
    }

    /// log2 of the spot price of A in B (fixed-point).
    fn spot_log2(pool: &PoolState) -> Result<i128, Error> {
        fp_log2(fp_div_checked(pool.reserve_b, pool.reserve_a)?)
    }

    fn load_observations(env: &Env) -> Vec<Observation> {
        env.storage()
            .persistent()
            .get(&DataKey::Observations)
            .unwrap_or(Vec::new(env))
    }

    /// Append an oracle observation for the current ledger, weighting the
    /// price that held since the previous observation by the ledgers elapsed.
    fn record_observation(env: &Env, pool: &PoolState) -> Result<(), Error> {
        let now = env.ledger().sequence();
        let mut observations = Self::load_observations(env);
        let next = match observations.last() {
            None => Observation { ledger: now, cum_log2_price: 0 },
            Some(last) if now > last.ledger => {
                let elapsed = (now - last.ledger) as i128;
                let weighted = Self::spot_log2(pool)?
                    .checked_mul(elapsed)
                    .ok_or(Error::Overflow)?;
                Observation {
                    ledger: now,
                    cum_log2_price: last.cum_log2_price.checked_add(weighted).ok_or(Error::Overflow)?,
                }
            }
            Some(_) => return Ok(()),
        };
        observations.push_back(next);
        while observations.len() > MAX_OBSERVATIONS {
            observations.pop_front();
        }
        env.storage().persistent().set(&DataKey::Observations, &observations);
        Ok(())
    }

    /// Geometric-mean TWAP over (up to) the last TWAP_WINDOW_LEDGERS ledgers,
    /// as log2(price). None until the oracle has history.
    fn twap_log2(env: &Env) -> Result<Option<i128>, Error> {
        let observations = Self::load_observations(env);
        let newest = match observations.last() {
            Some(o) => o,
            None => return Ok(None),
        };
        let target = newest.ledger.saturating_sub(TWAP_WINDOW_LEDGERS);

        // Latest observation at or before the window start, else the oldest.
        let mut base = observations.get(0).ok_or(Error::Overflow)?;
        for o in observations.iter() {
            if o.ledger <= target {
                base = o;
            } else {
                break;
            }
        }
        if newest.ledger <= base.ledger {
            return Ok(None);
        }
        let span = (newest.ledger - base.ledger) as i128;
        Ok(Some((newest.cum_log2_price - base.cum_log2_price) / span))
    }

    /// Classify spot against the TWAP band.
    fn deviation(env: &Env, pool: &PoolState) -> Result<Deviation, Error> {
        let twap = match Self::twap_log2(env)? {
            Some(t) => t,
            None => return Ok(Deviation::Within),
        };
        let band = fp_log2(SCALE + SCALE / 10_000 * DEVIATION_BAND_BPS)?;
        let spot = Self::spot_log2(pool)?;
        Ok(if spot < twap - band {
            Deviation::Below
        } else if spot > twap + band {
            Deviation::Above
        } else {
            Deviation::Within
        })
    }

    /// True when `after` sits outside the TWAP band and further from the TWAP
    /// than `before`. Swaps that move spot back toward the TWAP (arbitrage)
    /// never qualify.
    fn worsens_deviation(env: &Env, before: &PoolState, after: &PoolState) -> Result<bool, Error> {
        let twap = match Self::twap_log2(env)? {
            Some(t) => t,
            None => return Ok(false),
        };
        let band = fp_log2(SCALE + SCALE / 10_000 * DEVIATION_BAND_BPS)?;
        let dev_before = (Self::spot_log2(before)? - twap).abs();
        let dev_after = (Self::spot_log2(after)? - twap).abs();
        Ok(dev_after > band && dev_after > dev_before)
    }

    fn load_deferred(env: &Env) -> (i128, i128) {
        env.storage()
            .persistent()
            .get(&DataKey::Deferred)
            .unwrap_or((0, 0))
    }

    fn save_deferred(env: &Env, deferred_a: i128, deferred_b: i128) {
        env.storage()
            .persistent()
            .set(&DataKey::Deferred, &(deferred_a, deferred_b));
    }

    /// Constant-product output for `amount_in` (after fees).
    fn quote(pool: &PoolState, sell_a: bool, amount_in: i128) -> i128 {
        if sell_a {
            pool.reserve_b * amount_in / (pool.reserve_a + amount_in)
        } else {
            pool.reserve_a * amount_in / (pool.reserve_b + amount_in)
        }
    }

    /// Credit `amount` of the swap's input token pro-rata (by sell rate) to
    /// every active order. Returns the undistributed remainder.
    fn credit_rebates(env: &Env, token_a: bool, amount: i128) -> Result<i128, Error> {
        let seq: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::OrderSeq)
            .unwrap_or(0u64);
        let now = env.ledger().sequence();
        let is_active = |o: &TwammOrder| o.status == OrderStatus::Active && o.end_ledger > now;

        let mut total_rate: i128 = 0;
        for i in 1..=seq {
            if let Some(order) = env.storage().persistent().get::<DataKey, TwammOrder>(&DataKey::Order(i)) {
                if is_active(&order) {
                    total_rate = total_rate.checked_add(order.rate_per_ledger).ok_or(Error::Overflow)?;
                }
            }
        }
        if total_rate == 0 {
            return Ok(amount);
        }

        let mut distributed: i128 = 0;
        for i in 1..=seq {
            if let Some(order) = env.storage().persistent().get::<DataKey, TwammOrder>(&DataKey::Order(i)) {
                if !is_active(&order) {
                    continue;
                }
                let share = amount
                    .checked_mul(order.rate_per_ledger)
                    .ok_or(Error::Overflow)?
                    / total_rate;
                if share == 0 {
                    continue;
                }
                let key = DataKey::Rebate(i);
                let (mut ra, mut rb): (i128, i128) =
                    env.storage().persistent().get(&key).unwrap_or((0, 0));
                if token_a {
                    ra += share;
                } else {
                    rb += share;
                }
                env.storage().persistent().set(&key, &(ra, rb));
                distributed += share;
            }
        }
        Ok(amount - distributed)
    }

    /// Recompute aggregate rates by scanning all active orders.
    /// Called after an order is submitted or cancelled to keep `agg_rate_a/b` accurate.
    fn recompute_rates(env: &Env, pool: &mut PoolState) -> Result<(), Error> {
        let seq: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::OrderSeq)
            .unwrap_or(0u64);
        let current = env.ledger().sequence();
        let mut ra: i128 = 0;
        let mut rb: i128 = 0;
        for i in 1..=seq {
            if let Some(order) = env
                .storage()
                .persistent()
                .get::<DataKey, TwammOrder>(&DataKey::Order(i))
            {
                if order.status == OrderStatus::Active && order.end_ledger > current {
                    if order.sell_a {
                        ra = ra
                            .checked_add(order.rate_per_ledger)
                            .ok_or(Error::Overflow)?;
                    } else {
                        rb = rb
                            .checked_add(order.rate_per_ledger)
                            .ok_or(Error::Overflow)?;
                    }
                }
            }
        }
        pool.agg_rate_a = ra;
        pool.agg_rate_b = rb;
        Ok(())
    }
}

// ─── Public interface ────────────────────────────────────────────────────────

#[contractimpl]
impl TwammContract {
    // ── Initialisation ────────────────────────────────────────────────────────

    /// Initialise the AMM pool.
    ///
    /// * `admin`           – address that can pause/unpause and change fees.
    /// * `initial_a`       – initial liquidity for token A.
    /// * `initial_b`       – initial liquidity for token B.
    /// * `fee_bps`         – LP swap fee in basis points (max 1000 = 10%).
    pub fn initialize(
        env: Env,
        admin: Address,
        initial_a: i128,
        initial_b: i128,
        fee_bps: u32,
    ) -> Result<(), Error> {
        if env.storage().persistent().has(&DataKey::Pool) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        if initial_a <= 0 || initial_b <= 0 {
            return Err(Error::InvalidAmount);
        }
        if fee_bps > 1000 {
            return Err(Error::InvalidAmount);
        }

        let pool = PoolState {
            reserve_a: initial_a,
            reserve_b: initial_b,
            fee_bps,
            admin: admin.clone(),
            last_updated_ledger: env.ledger().sequence(),
            agg_rate_a: 0,
            agg_rate_b: 0,
            paused: false,
        };
        Self::save_pool(&env, &pool);
        Self::record_observation(&env, &pool)?;

        env.events().publish(
            (symbol_short!("init"), symbol_short!("twamm")),
            (admin, initial_a, initial_b, fee_bps),
        );
        Ok(())
    }

    // ── Instant spot swap ─────────────────────────────────────────────────────

    /// Swap `amount_in` of token A for token B (or B→A if `sell_a = false`).
    ///
    /// Applies the constant-product formula after first settling any pending
    /// virtual orders (lazy evaluation).  Fee is deducted from `amount_in`.
    pub fn swap(
        env: Env,
        caller: Address,
        sell_a: bool,
        amount_in: i128,
        min_out: i128,
    ) -> Result<i128, Error> {
        caller.require_auth();
        if amount_in <= 0 {
            return Err(Error::InvalidAmount);
        }

        let mut pool = Self::load_pool(&env)?;
        if pool.paused {
            return Err(Error::Paused);
        }

        // Lazy-evaluate pending virtual orders.
        Self::apply_virtual_orders(&env, &mut pool)?;

        // Deduct fee.
        let fee = amount_in * pool.fee_bps as i128 / 10_000;
        let mut effective_in = amount_in - fee;

        // A→B: dy = y * dx / (x + dx); B→A: dx = x * dy / (y + dy)
        let mut amount_out = Self::quote(&pool, sell_a, effective_in);

        // A swap that would push spot further outside the TWAP band while
        // long-horizon orders are active pays a manipulation fee, credited to
        // those orders.
        let mut manipulation_fee: i128 = 0;
        if pool.agg_rate_a > 0 || pool.agg_rate_b > 0 {
            let mut after = pool.clone();
            if sell_a {
                after.reserve_a += effective_in;
                after.reserve_b -= amount_out;
            } else {
                after.reserve_b += effective_in;
                after.reserve_a -= amount_out;
            }
            if after.reserve_a > 0
                && after.reserve_b > 0
                && Self::worsens_deviation(&env, &pool, &after)?
            {
                manipulation_fee = amount_in * MANIPULATION_FEE_BPS / 10_000;
                effective_in -= manipulation_fee;
                amount_out = Self::quote(&pool, sell_a, effective_in);
            }
        }

        if amount_out < min_out {
            return Err(Error::InsufficientLiquidity);
        }

        if sell_a {
            pool.reserve_a += effective_in;
            pool.reserve_b -= amount_out;
        } else {
            pool.reserve_b += effective_in;
            pool.reserve_a -= amount_out;
        }

        if pool.reserve_a <= 0 || pool.reserve_b <= 0 {
            return Err(Error::InsufficientLiquidity);
        }

        if manipulation_fee > 0 {
            // Any rounding remainder stays in the pool.
            let remainder = Self::credit_rebates(&env, sell_a, manipulation_fee)?;
            if sell_a {
                pool.reserve_a += remainder;
            } else {
                pool.reserve_b += remainder;
            }
            env.events().publish(
                (symbol_short!("manip"), symbol_short!("twamm")),
                (caller.clone(), sell_a, manipulation_fee),
            );
        }

        Self::save_pool(&env, &pool);
        env.events().publish(
            (symbol_short!("swap"), symbol_short!("twamm")),
            (caller, sell_a, amount_in, amount_out),
        );
        Ok(amount_out)
    }

    // ── Add / Remove liquidity ────────────────────────────────────────────────

    /// Add liquidity proportionally.  Returns the LP share minted (scaled by SCALE).
    pub fn add_liquidity(
        env: Env,
        provider: Address,
        amount_a: i128,
        amount_b: i128,
    ) -> Result<i128, Error> {
        provider.require_auth();
        if amount_a <= 0 || amount_b <= 0 {
            return Err(Error::InvalidAmount);
        }

        let mut pool = Self::load_pool(&env)?;
        if pool.paused {
            return Err(Error::Paused);
        }
        Self::apply_virtual_orders(&env, &mut pool)?;

        pool.reserve_a += amount_a;
        pool.reserve_b += amount_b;
        Self::save_pool(&env, &pool);

        let lp_minted = isqrt(amount_a.saturating_mul(amount_b));
        env.events().publish(
            (symbol_short!("addliq"), symbol_short!("twamm")),
            (provider, amount_a, amount_b),
        );
        Ok(lp_minted)
    }

    // ── TWAMM order submission ────────────────────────────────────────────────

    /// Submit a new TWAMM order.
    ///
    /// The caller deposits `amount` of the sell token into the contract's
    /// virtual order pool.  The order is executed linearly over
    /// `duration_ledgers` ledgers.
    ///
    /// Returns the assigned order ID.
    pub fn submit_order(
        env: Env,
        owner: Address,
        sell_a: bool,
        amount: i128,
        duration_ledgers: u32,
    ) -> Result<u64, Error> {
        owner.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if duration_ledgers < MIN_ORDER_DURATION_LEDGERS {
            return Err(Error::InvalidDuration);
        }

        let mut pool = Self::load_pool(&env)?;
        if pool.paused {
            return Err(Error::Paused);
        }

        // Settle pending virtual orders before registering the new rate.
        Self::apply_virtual_orders(&env, &mut pool)?;

        let start_ledger = env.ledger().sequence();
        let end_ledger = start_ledger
            .checked_add(duration_ledgers)
            .ok_or(Error::Overflow)?;

        // Fixed-point rate per ledger.
        let rate_per_ledger = fp_div_checked(amount, duration_ledgers as i128)?;

        let id = Self::next_order_id(&env)?;
        let order = TwammOrder {
            id,
            owner: owner.clone(),
            sell_a,
            total_amount: amount,
            executed_amount: 0,
            rate_per_ledger,
            start_ledger,
            end_ledger,
            status: OrderStatus::Active,
        };
        Self::save_order(&env, &order);

        // Update aggregate rates incrementally.
        if sell_a {
            pool.agg_rate_a = pool
                .agg_rate_a
                .checked_add(rate_per_ledger)
                .ok_or(Error::Overflow)?;
        } else {
            pool.agg_rate_b = pool
                .agg_rate_b
                .checked_add(rate_per_ledger)
                .ok_or(Error::Overflow)?;
        }
        Self::save_pool(&env, &pool);

        env.events().publish(
            (symbol_short!("order"), symbol_short!("twamm")),
            (owner, id, sell_a, amount, duration_ledgers),
        );
        Ok(id)
    }

    // ── Order cancellation ────────────────────────────────────────────────────

    /// Cancel an active TWAMM order and receive a proportional refund of the
    /// unexecuted balance.
    ///
    /// The refund is computed as:
    /// ```text
    /// refund = total_amount * (end_ledger - current_ledger) / duration_ledgers
    /// ```
    ///
    /// Returns the refund amount.
    pub fn cancel_order(env: Env, caller: Address, order_id: u64) -> Result<i128, Error> {
        caller.require_auth();

        let mut order = Self::load_order(&env, order_id)?;

        if order.owner != caller {
            return Err(Error::Unauthorized);
        }
        if order.status != OrderStatus::Active {
            return Err(Error::OrderNotActive);
        }

        let mut pool = Self::load_pool(&env)?;

        // Settle pending virtual orders before cancellation.
        Self::apply_virtual_orders(&env, &mut pool)?;

        let current_ledger = env.ledger().sequence();
        let duration = (order.end_ledger - order.start_ledger) as i128;

        // Proportion of duration remaining (clamped to [0, 1]).
        let remaining_ledgers = if current_ledger >= order.end_ledger {
            0i128
        } else {
            (order.end_ledger - current_ledger) as i128
        };

        // Refund = total_amount * remaining_ledgers / total_duration
        let refund = if duration > 0 {
            order.total_amount * remaining_ledgers / duration
        } else {
            0
        };

        order.executed_amount = order.total_amount - refund;
        order.status = OrderStatus::Cancelled;
        Self::save_order(&env, &order);

        // Remove rate contribution and recompute aggregates.
        Self::recompute_rates(&env, &mut pool)?;
        Self::save_pool(&env, &pool);

        env.events().publish(
            (symbol_short!("cancel"), symbol_short!("twamm")),
            (caller, order_id, refund),
        );
        Ok(refund)
    }

    // ── Settlement of completed orders ────────────────────────────────────────

    /// Settle (mark completed) all expired orders, updating aggregate rates.
    ///
    /// Anyone can call this to clean up stale orders and reclaim gas.
    pub fn settle_expired(env: Env) -> Result<u32, Error> {
        let mut pool = Self::load_pool(&env)?;
        Self::apply_virtual_orders(&env, &mut pool)?;

        let current_ledger = env.ledger().sequence();
        let seq: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::OrderSeq)
            .unwrap_or(0u64);

        let mut settled: u32 = 0;
        for i in 1..=seq {
            if let Some(mut order) = env
                .storage()
                .persistent()
                .get::<DataKey, TwammOrder>(&DataKey::Order(i))
            {
                if order.status == OrderStatus::Active && current_ledger >= order.end_ledger {
                    order.executed_amount = order.total_amount;
                    order.status = OrderStatus::Completed;
                    Self::save_order(&env, &order);
                    settled += 1;
                }
            }
        }

        if settled > 0 {
            Self::recompute_rates(&env, &mut pool)?;
        }
        // Always persist the settlement above, so reserves stay in step with
        // the oracle observations and deferred flow it recorded.
        Self::save_pool(&env, &pool);

        Ok(settled)
    }

    // ── Read-only queries ─────────────────────────────────────────────────────

    /// Return current pool state (reserves, fee, rates).
    pub fn get_pool(env: Env) -> Result<PoolState, Error> {
        Self::load_pool(&env)
    }

    /// Return a specific order by ID.
    pub fn get_order(env: Env, order_id: u64) -> Result<TwammOrder, Error> {
        Self::load_order(&env, order_id)
    }

    /// Return the total number of orders ever created.
    pub fn order_count(env: Env) -> u64 {
        env.storage()
            .persistent()
            .get(&DataKey::OrderSeq)
            .unwrap_or(0u64)
    }

    /// Return the current spot price of A in terms of B (fixed-point).
    pub fn spot_price(env: Env) -> Result<i128, Error> {
        let pool = Self::load_pool(&env)?;
        Ok(fp_div(pool.reserve_b, pool.reserve_a))
    }

    /// Geometric-mean TWAP of A in terms of B (fixed-point) from the recorded
    /// observations; falls back to spot until the oracle has history.
    pub fn twap_price(env: Env) -> Result<i128, Error> {
        let pool = Self::load_pool(&env)?;
        match Self::twap_log2(&env)? {
            Some(log2_price) => fp_exp2(log2_price),
            None => Ok(fp_div(pool.reserve_b, pool.reserve_a)),
        }
    }

    /// Virtual-order flow currently held back, as raw `(token A, token B)`.
    pub fn deferred_flow(env: Env) -> (i128, i128) {
        let (a, b) = Self::load_deferred(&env);
        (a / SCALE, b / SCALE)
    }

    /// Manipulation-fee credit owed to an order, as raw `(token A, token B)`.
    pub fn order_rebate(env: Env, order_id: u64) -> (i128, i128) {
        env.storage()
            .persistent()
            .get(&DataKey::Rebate(order_id))
            .unwrap_or((0, 0))
    }

    // ── Admin functions ───────────────────────────────────────────────────────

    /// Pause or unpause the pool.
    pub fn set_paused(env: Env, admin: Address, paused: bool) -> Result<(), Error> {
        admin.require_auth();
        let mut pool = Self::load_pool(&env)?;
        if pool.admin != admin {
            return Err(Error::Unauthorized);
        }
        pool.paused = paused;
        Self::save_pool(&env, &pool);
        let sym = if paused {
            symbol_short!("paused")
        } else {
            symbol_short!("unpaused")
        };
        env.events()
            .publish((sym, symbol_short!("twamm")), (admin,));
        Ok(())
    }

    /// Update the LP fee (in basis points).
    pub fn set_fee(env: Env, admin: Address, fee_bps: u32) -> Result<(), Error> {
        admin.require_auth();
        let mut pool = Self::load_pool(&env)?;
        if pool.admin != admin {
            return Err(Error::Unauthorized);
        }
        if fee_bps > 1000 {
            return Err(Error::InvalidAmount);
        }
        pool.fee_bps = fee_bps;
        Self::save_pool(&env, &pool);
        Ok(())
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod test_manipulation;

#[cfg(test)]
mod test {
    use super::*;
    use soroban_sdk::{testutils::{Address as _, Ledger}, Env};

    fn setup() -> (Env, Address, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, TwammContract);
        let admin = Address::generate(&env);
        (env, admin, contract_id)
    }

    #[test]
    fn test_initialize() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000, &2_000_000, &30);
        let pool = client.get_pool();
        assert_eq!(pool.reserve_a, 1_000_000);
        assert_eq!(pool.reserve_b, 2_000_000);
        assert_eq!(pool.fee_bps, 30);
    }

    #[test]
    fn test_initialize_twice_fails() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000, &2_000_000, &30);
        assert_eq!(
            client.try_initialize(&admin, &1_000_000, &2_000_000, &30),
            Err(Ok(Error::AlreadyInitialized))
        );
    }

    #[test]
    fn test_spot_swap() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000, &1_000_000, &30);
        let trader = Address::generate(&env);
        let out = client.swap(&trader, &true, &10_000, &0);
        assert!(out > 0 && out < 10_000);
        let pool = client.get_pool();
        // Pool reserve A increased, B decreased.
        assert!(pool.reserve_a > 1_000_000);
        assert!(pool.reserve_b < 1_000_000);
    }

    #[test]
    fn test_submit_order_rejects_duration_below_minimum() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        assert_eq!(
            client.try_submit_order(&trader, &true, &100_000, &(MIN_ORDER_DURATION_LEDGERS - 1)),
            Err(Ok(Error::InvalidDuration))
        );
    }

    #[test]
    fn test_submit_order() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        let id = client.submit_order(&trader, &true, &100_000, &100);
        assert_eq!(id, 1);
        let order = client.get_order(&id);
        assert_eq!(order.owner, trader);
        assert_eq!(order.rate_per_ledger, fp_div_checked(100_000, 100).unwrap());
        assert_eq!(order.status, OrderStatus::Active);
    }

    #[test]
    fn test_submit_order_rejects_rate_overflow() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        // The scaled numerator cannot fit in i128 and must fail instead of wrapping.
        assert_eq!(
            client.try_submit_order(&trader, &true, &i128::MAX, &MIN_ORDER_DURATION_LEDGERS),
            Err(Ok(Error::Overflow))
        );
    }

    #[test]
    fn test_aggregate_rate_overflow_is_rejected() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        let amount = i128::MAX / SCALE;

        for _ in 0..10 {
            client
                .submit_order(&trader, &true, &amount, &MIN_ORDER_DURATION_LEDGERS);
        }
        assert_eq!(
            client.try_submit_order(&trader, &true, &amount, &MIN_ORDER_DURATION_LEDGERS),
            Err(Ok(Error::Overflow))
        );
    }

    #[test]
    fn test_multiple_opposing_orders_keep_balanced_pool_near_spot_price() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);

        for _ in 0..4 {
            client.submit_order(&trader, &true, &100_000, &100);
            client
                .submit_order(&trader, &false, &100_000, &100);
        }

        env.ledger().with_mut(|ledger| ledger.sequence_number += 50);
        // A spot swap forces lazy settlement of the accumulated virtual orders.
        client.swap(&trader, &true, &1_000, &0);

        let price = client.spot_price();
        let one_percent = SCALE / 100;
        assert!(
            (price - SCALE).abs() <= one_percent,
            "balanced opposing orders should keep spot near 1.0; price={}",
            price
        );
    }

    #[test]
    fn test_cancel_order_refund() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        // Submit order for 100 ledgers
        let id = client.submit_order(&trader, &true, &100_000, &100);

        // Advance 50 ledgers (halfway)
        env.ledger().with_mut(|li| li.sequence_number += 50);

        let refund = client.cancel_order(&trader, &id);
        // ~50% of 100_000 should be refunded (allow rounding)
        assert!(refund >= 49_000 && refund <= 51_000, "refund={}", refund);

        let order = client.get_order(&id);
        assert_eq!(order.status, OrderStatus::Cancelled);
    }

    #[test]
    fn test_cancel_completed_order_fails() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        let id = client.submit_order(&trader, &true, &100_000, &10);
        // Advance past expiry
        env.ledger().with_mut(|li| li.sequence_number += 20);
        client.settle_expired();
        assert_eq!(
            client.try_cancel_order(&trader, &id),
            Err(Ok(Error::OrderNotActive))
        );
    }

    #[test]
    fn test_pause_blocks_swap() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000, &1_000_000, &30);
        client.set_paused(&admin, &true);
        let trader = Address::generate(&env);
        assert_eq!(
            client.try_swap(&trader, &true, &1000, &0),
            Err(Ok(Error::Paused))
        );
    }

    #[test]
    fn test_settle_expired() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        client.submit_order(&trader, &true, &100_000, &10);
        client.submit_order(&trader, &false, &50_000, &10);
        // Advance past both orders
        env.ledger().with_mut(|li| li.sequence_number += 10);
        let settled = client.settle_expired();
        assert_eq!(settled, 2);
    }

    #[test]
    fn test_lazy_virtual_order_affects_reserves() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        // Submit A→B TWAMM order (only one direction, simple linear path)
        client
            .submit_order(&trader, &true, &10_000_000, &100);

        let pool_before = client.get_pool();
        // Advance 10 ledgers
        env.ledger().with_mut(|li| li.sequence_number += 10);

        // Trigger lazy evaluation via a swap
        client.swap(&trader, &false, &100, &0);

        let pool_after = client.get_pool();
        // A reserves should have increased (virtual A→B orders pushed A in)
        assert!(pool_after.reserve_a > pool_before.reserve_a);
    }

    #[test]
    fn test_spot_price() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000, &2_000_000, &30);
        // price of A in B = reserve_b / reserve_a = 2.0 (in fp)
        let price = client.spot_price();
        assert_eq!(price, 2 * SCALE);
    }

    #[test]
    fn test_order_count() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        assert_eq!(client.order_count(), 0);
        let trader = Address::generate(&env);
        client.submit_order(&trader, &true, &1_000, &10);
        assert_eq!(client.order_count(), 1);
    }

    #[test]
    fn test_unauthorized_cancel() {
        let (env, admin, contract_id) = setup();
        let client = TwammContractClient::new(&env, &contract_id);
        client
            .initialize(&admin, &1_000_000_000, &1_000_000_000, &30);
        let trader = Address::generate(&env);
        let attacker = Address::generate(&env);
        let id = client.submit_order(&trader, &true, &1_000, &10);
        assert_eq!(
            client.try_cancel_order(&attacker, &id),
            Err(Ok(Error::Unauthorized))
        );
    }
}
