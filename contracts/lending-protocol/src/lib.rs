// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

//! # Lending Protocol
//!
//! A simple over-collateralised lending pool.
//!
//! ## Collateral rules
//! - **Borrow**: `(borrowed + amount) * 150 ≤ deposited * 100`
//!   (minimum 150 % collateralisation ratio).
//! - **Withdraw**: `(deposited - amount) * 100 ≥ borrowed * 150`
//!   (same ratio must hold after withdrawal).
//! - **Liquidation threshold**: `borrowed * 110 > deposited * 100`
//!   (position is under-water when collateral falls below 110 %).
//!
//! ## Credit scoring
//! Each successful repayment increments the user's `credit_score` by 5.

#![no_std]

mod storage;
mod types;

use soroban_sdk::{contract, contractimpl, symbol_short, Address, Env};

use crate::storage::{
    get_interest_indices, get_interest_rate_config, get_position, get_total_borrowed,
    get_total_deposited, is_initialized, set_admin, set_initialized, set_interest_indices,
    set_interest_rate_config, set_position, set_total_borrowed, set_total_deposited,
};
use crate::types::{Error, InterestIndices, InterestRateConfig, PoolStats, UserPosition};

/// Minimum collateralisation ratio numerator (150 %).
const COLLATERAL_RATIO_NUM: i128 = 150;
/// Minimum collateralisation ratio denominator.
const COLLATERAL_RATIO_DEN: i128 = 100;
/// Liquidation threshold numerator (110 %).
const LIQUIDATION_THRESHOLD_NUM: i128 = 110;
/// Liquidation bonus: liquidator receives 110 % of the repaid amount.
const LIQUIDATION_BONUS_NUM: i128 = 110;
const LIQUIDATION_BONUS_DEN: i128 = 100;
/// Credit score increment per repayment.
const CREDIT_SCORE_INCREMENT: i128 = 5;
/// Fixed-point index scale (1e18).
const INDEX_SCALE: i128 = 1_000_000_000_000_000_000;
/// Seconds in a 365-day year.
const SECONDS_PER_YEAR: u128 = 31_536_000;
/// Basis-point denominator.
const BPS_DENOMINATOR: u128 = 10_000;

#[contract]
pub struct LendingProtocol;

#[contractimpl]
impl LendingProtocol {
    // ── Initialisation ────────────────────────────────────────────────────────

    /// Initialise the pool with an admin address.
    ///
    /// # Errors
    /// - [`Error::AlreadyInitialized`] if called more than once.
    pub fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        if is_initialized(&env) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        set_admin(&env, &admin);
        set_interest_indices(
            &env,
            &InterestIndices {
                borrow_index: INDEX_SCALE,
                liquidity_index: INDEX_SCALE,
                last_accrual_timestamp: env.ledger().timestamp(),
            },
        );
        set_initialized(&env);
        Ok(())
    }

    /// Configure the calibrated two-kink variable-borrow-rate model.
    pub fn set_interest_rate_model(
        env: Env,
        admin: Address,
        base_rate_bps: u32,
        optimal_utilization_bps: u32,
        slope_1_bps: u32,
        slope_2_bps: u32,
        max_rate_bps: u32,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        let stored_admin = storage::get_admin(&env);
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        admin.require_auth();
        let config = InterestRateConfig {
            base_rate_bps,
            optimal_utilization_bps,
            slope_1_bps,
            slope_2_bps,
            max_rate_bps,
        };
        validate_interest_rate_config(&config)?;
        set_interest_rate_config(&env, &config);
        Ok(())
    }

    /// Return the current borrow APY in basis points.
    pub fn get_borrow_rate(env: Env) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        let utilization = calculate_utilization_rate(
            get_total_deposited(&env),
            get_total_borrowed(&env),
        );
        let utilization_bps = utilization.clamp(0, 10_000) as u32;
        let config = get_interest_rate_config(&env);
        calculate_two_kink_rate(utilization_bps, &config)
            .map(|rate| rate as i128)
    }

    /// Accrue borrow and liquidity interest since the prior update.
    pub fn accrue_interest(env: Env) -> Result<InterestIndices, Error> {
        ensure_initialized(&env)?;
        accrue_pool(&env)
    }

    /// Return pool-wide compounding indices.
    pub fn get_interest_indices(env: Env) -> InterestIndices {
        get_interest_indices(&env)
    }

    // ── Deposit ───────────────────────────────────────────────────────────────

    /// Deposit `amount` tokens as collateral.
    ///
    /// # Errors
    /// - [`Error::InvalidAmount`] if `amount ≤ 0`.
    pub fn deposit(env: Env, user: Address, amount: i128) -> Result<(), Error> {
        ensure_initialized(&env)?;
        user.require_auth();
        validate_amount(amount)?;

        let mut pos = get_position(&env, &user);
        let indices = accrue_pool(&env)?;
        refresh_position(&mut pos, indices.borrow_index)?;
        pos.deposited = pos
            .deposited
            .checked_add(amount)
            .ok_or(Error::InvalidAmount)?;
        pos.last_updated = env.ledger().timestamp();
        set_position(&env, &user, &pos);

        let new_total = get_total_deposited(&env)
            .checked_add(amount)
            .ok_or(Error::InvalidAmount)?;
        set_total_deposited(&env, new_total);

        env.events()
            .publish((symbol_short!("deposit"), user), amount);
        Ok(())
    }

    // ── Withdraw ──────────────────────────────────────────────────────────────

    /// Withdraw `amount` tokens from the collateral pool.
    ///
    /// # Errors
    /// - [`Error::InvalidAmount`] if `amount ≤ 0`.
    /// - [`Error::InsufficientBalance`] if the user has deposited less than `amount`.
    /// - [`Error::InsufficientCollateral`] if withdrawal would breach the 150 % ratio.
    pub fn withdraw(env: Env, user: Address, amount: i128) -> Result<(), Error> {
        ensure_initialized(&env)?;
        user.require_auth();
        validate_amount(amount)?;

        let mut pos = get_position(&env, &user);
        let indices = accrue_pool(&env)?;
        refresh_position(&mut pos, indices.borrow_index)?;
        if pos.deposited < amount {
            return Err(Error::InsufficientBalance);
        }

        let remaining_deposit = pos
            .deposited
            .checked_sub(amount)
            .ok_or(Error::InvalidAmount)?;

        // Ensure remaining collateral still covers outstanding borrows.
        if pos.borrowed > 0 {
            check_collateral_ratio(remaining_deposit, pos.borrowed)?;
        }

        pos.deposited = remaining_deposit;
        pos.last_updated = env.ledger().timestamp();
        set_position(&env, &user, &pos);

        let new_total = get_total_deposited(&env)
            .checked_sub(amount)
            .ok_or(Error::InvalidAmount)?;
        set_total_deposited(&env, new_total);

        env.events()
            .publish((symbol_short!("withdraw"), user), amount);
        Ok(())
    }

    // ── Borrow ────────────────────────────────────────────────────────────────

    /// Borrow `amount` tokens against deposited collateral.
    ///
    /// # Errors
    /// - [`Error::InvalidAmount`] if `amount ≤ 0`.
    /// - [`Error::InsufficientCollateral`] if the borrow would breach the 150 % ratio.
    pub fn borrow(env: Env, user: Address, amount: i128) -> Result<(), Error> {
        ensure_initialized(&env)?;
        user.require_auth();
        validate_amount(amount)?;

        let mut pos = get_position(&env, &user);
        let indices = accrue_pool(&env)?;
        refresh_position(&mut pos, indices.borrow_index)?;
        let new_borrowed = pos
            .borrowed
            .checked_add(amount)
            .ok_or(Error::InvalidAmount)?;

        // Check if collateral ratio is maintained: (borrowed + amount) * 150 <= deposited * 100
        check_collateral_ratio(pos.deposited, new_borrowed)?;

        pos.borrowed = new_borrowed;
        pos.last_updated = env.ledger().timestamp();
        set_position(&env, &user, &pos);

        let new_total = get_total_borrowed(&env)
            .checked_add(amount)
            .ok_or(Error::InvalidAmount)?;
        set_total_borrowed(&env, new_total);

        env.events()
            .publish((symbol_short!("borrow"), user), amount);
        Ok(())
    }

    // ── Repay ─────────────────────────────────────────────────────────────────

    /// Repay up to `amount` of the caller's outstanding borrow.
    ///
    /// The actual repaid amount is capped at the outstanding balance so callers
    /// may safely pass [`i128::MAX`] to repay everything.
    ///
    /// # Errors
    /// - [`Error::InvalidAmount`] if `amount ≤ 0` or nothing outstanding.
    pub fn repay(env: Env, user: Address, amount: i128) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        user.require_auth();
        validate_amount(amount)?;

        let mut pos = get_position(&env, &user);
        let indices = accrue_pool(&env)?;
        refresh_position(&mut pos, indices.borrow_index)?;

        // Cap repayment at outstanding balance.
        let actual_repay = amount.min(pos.borrowed);
        if actual_repay == 0 {
            // Nothing to repay — treat as invalid amount.
            return Err(Error::InvalidAmount);
        }

        pos.borrowed = pos
            .borrowed
            .checked_sub(actual_repay)
            .ok_or(Error::InvalidAmount)?;
        pos.credit_score = pos
            .credit_score
            .checked_add(CREDIT_SCORE_INCREMENT)
            .ok_or(Error::InvalidAmount)?;
        pos.last_updated = env.ledger().timestamp();
        set_position(&env, &user, &pos);

        let new_total = get_total_borrowed(&env)
            .checked_sub(actual_repay)
            .ok_or(Error::InvalidAmount)?;
        set_total_borrowed(&env, new_total);

        env.events().publish(
            (symbol_short!("repayment"), user.clone()),
            (actual_repay, pos.credit_score),
        );

        Ok(actual_repay)
    }

    // ── Liquidate ─────────────────────────────────────────────────────────────

    /// Liquidate an under-collateralised position.
    ///
    /// The liquidator repays up to `amount` of the borrower's debt and receives
    /// 110 % of the repaid value as collateral (10 % liquidation bonus).
    ///
    /// # Errors
    /// - [`Error::InvalidAmount`] if `amount ≤ 0`.
    /// - [`Error::NothingToLiquidate`] if the borrower has no outstanding debt.
    /// - [`Error::PositionNotUndercollateralized`] if the position is healthy.
    /// - [`Error::LiquidationExceedsBorrow`] if `amount` exceeds the borrower's debt.
    /// - [`Error::InsufficientBalance`] if the borrower's collateral cannot cover
    ///   the liquidation bonus.
    pub fn liquidate(
        env: Env,
        liquidator: Address,
        user: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        liquidator.require_auth();
        validate_amount(amount)?;
        if liquidator == user {
            // Without this, a borrower could "liquidate" themselves: the
            // collateral seized from `user` and the collateral credited to
            // `liquidator` are the same storage slot when they're the same
            // address, so the seizure nets to zero while the debt reduction
            // is real — erasing debt for free with no actual repayment.
            return Err(Error::SelfLiquidationNotAllowed);
        }
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let mut pos = get_position(&env, &user);

        if pos.borrowed == 0 {
            return Err(Error::NothingToLiquidate);
        }

        // Position is healthy — cannot liquidate if borrowed * 110 <= deposited * 100.
        let liq_req = pos
            .borrowed
            .checked_mul(LIQUIDATION_THRESHOLD_NUM)
            .ok_or(Error::InvalidAmount)?;
        let dep_threshold = pos
            .deposited
            .checked_mul(COLLATERAL_RATIO_DEN)
            .ok_or(Error::InvalidAmount)?;

        if liq_req <= dep_threshold {
            return Err(Error::PositionNotUndercollateralized);
        }

        // Liquidation amount must not exceed outstanding debt.
        if amount > pos.borrowed {
            return Err(Error::LiquidationExceedsBorrow);
        }

        let collateral_to_seize = calculate_liquidation_seizure(amount)?;

        // Ensure the borrower has enough collateral to cover the seizure.
        if collateral_to_seize > pos.deposited {
            return Err(Error::InsufficientBalance);
        }

        pos.borrowed = pos
            .borrowed
            .checked_sub(amount)
            .ok_or(Error::InvalidAmount)?;
        pos.deposited = pos
            .deposited
            .checked_sub(collateral_to_seize)
            .ok_or(Error::InvalidAmount)?;
        pos.last_updated = env.ledger().timestamp();
        set_position(&env, &user, &pos);

        // Credit the liquidator with the seized collateral.
        let mut liq_pos = get_position(&env, &liquidator);
        liq_pos.deposited = liq_pos
            .deposited
            .checked_add(collateral_to_seize)
            .ok_or(Error::InvalidAmount)?;
        set_position(&env, &liquidator, &liq_pos);

        let new_total_borrowed = get_total_borrowed(&env)
            .checked_sub(amount)
            .ok_or(Error::InvalidAmount)?;
        set_total_borrowed(&env, new_total_borrowed);

        let new_total_deposited = get_total_deposited(&env)
            .checked_sub(collateral_to_seize)
            .ok_or(Error::InvalidAmount)?;
        set_total_deposited(&env, new_total_deposited);

        env.events().publish(
            (symbol_short!("liquidate"), user),
            (liquidator, amount, collateral_to_seize),
        );

        Ok(collateral_to_seize)
    }

    // ── Read-only queries ─────────────────────────────────────────────────────

    /// Returns aggregate pool statistics.
    pub fn get_stats(env: Env) -> PoolStats {
        let total_d = get_total_deposited(&env);
        let total_b = get_total_borrowed(&env);
        let rate = calculate_utilization_rate(total_d, total_b);
        PoolStats {
            total_deposited: total_d,
            total_borrowed: total_b,
            interest_rate: rate,
        }
    }

    /// Returns the position for `user`.
    pub fn get_user_position(env: Env, user: Address) -> UserPosition {
        let mut pos = get_position(&env, &user);
        let indices = accrue_pool(&env).expect("Interest accrual failed");
        refresh_position(&mut pos, indices.borrow_index)
            .expect("Interest index refresh overflow");
        set_position(&env, &user, &pos);
        pos
    }
}

// ── Private helpers ───────────────────────────────────────────────────────────

fn ensure_initialized(env: &Env) -> Result<(), Error> {
    if !is_initialized(env) {
        return Err(Error::NotInitialized);
    }
    Ok(())
}

fn validate_amount(amount: i128) -> Result<(), Error> {
    if amount <= 0 {
        return Err(Error::InvalidAmount);
    }
    Ok(())
}

fn check_collateral_ratio(deposited: i128, borrowed: i128) -> Result<(), Error> {
    if borrowed == 0 {
        return Ok(());
    }
    let req_collateral = borrowed
        .checked_mul(COLLATERAL_RATIO_NUM)
        .ok_or(Error::InvalidAmount)?;
    let actual_collateral = deposited
        .checked_mul(COLLATERAL_RATIO_DEN)
        .ok_or(Error::InvalidAmount)?;

    if req_collateral > actual_collateral {
        return Err(Error::InsufficientCollateral);
    }
    Ok(())
}

fn calculate_liquidation_seizure(amount: i128) -> Result<i128, Error> {
    let scaled = amount
        .checked_mul(LIQUIDATION_BONUS_NUM)
        .ok_or(Error::InvalidAmount)?;
    let seized = scaled
        .checked_div(LIQUIDATION_BONUS_DEN)
        .ok_or(Error::InvalidAmount)?;
    Ok(seized)
}

fn calculate_utilization_rate(total_deposited: i128, total_borrowed: i128) -> i128 {
    if total_deposited <= 0 {
        return 0;
    }
    total_borrowed
        .checked_mul(10_000)
        .and_then(|val| val.checked_div(total_deposited))
        .unwrap_or(0)
}

fn validate_interest_rate_config(config: &InterestRateConfig) -> Result<(), Error> {
        if config.optimal_utilization_bps == 0
            || config.optimal_utilization_bps >= 10_000
            || config.max_rate_bps > 10_000
            || config.base_rate_bps > config.max_rate_bps
            || config.slope_1_bps > config.max_rate_bps
            || config.slope_2_bps == 0
        {
            return Err(Error::InvalidInterestConfig);
        }
        Ok(())
}

fn calculate_two_kink_rate(
        utilization_bps: u32,
        config: &InterestRateConfig,
    ) -> Result<u32, Error> {
        if utilization_bps > 10_000 {
            return Err(Error::InvalidInterestConfig);
        }
        let rate = if utilization_bps <= config.optimal_utilization_bps {
            (config.base_rate_bps as u128)
                .checked_add(
                    (utilization_bps as u128)
                        .checked_mul(config.slope_1_bps as u128)
                        .ok_or(Error::Overflow)?
                        .checked_div(BPS_DENOMINATOR)
                        .ok_or(Error::Overflow)?,
                )
                .ok_or(Error::Overflow)?
        } else {
            let remaining = 10_000u32
                .checked_sub(config.optimal_utilization_bps)
                .ok_or(Error::InvalidInterestConfig)?;
            let excess = utilization_bps
                .checked_sub(config.optimal_utilization_bps)
                .ok_or(Error::InvalidInterestConfig)?;
            (config.base_rate_bps as u128)
                .checked_add(config.slope_1_bps as u128)
                .and_then(|v| {
                    v.checked_add(
                        (excess as u128)
                            .checked_mul(config.slope_2_bps as u128)?
                            .checked_div(remaining as u128)?,
                    )
                })
                .ok_or(Error::Overflow)?
        };
        Ok(rate.min(config.max_rate_bps as u128) as u32)
}

fn calculate_compounded_index(
        index: i128,
        rate_bps: u32,
        utilization_bps: u32,
        elapsed_seconds: u64,
    ) -> Result<i128, Error> {
        if index <= 0 || elapsed_seconds == 0 {
            return Ok(index);
        }
        let increment = (index as u128)
            .checked_mul(rate_bps as u128)
            .and_then(|v| v.checked_mul(utilization_bps as u128))
            .and_then(|v| v.checked_mul(elapsed_seconds as u128))
            .and_then(|v| v.checked_div(BPS_DENOMINATOR))
            .and_then(|v| v.checked_div(BPS_DENOMINATOR))
            .and_then(|v| v.checked_div(SECONDS_PER_YEAR))
            .ok_or(Error::Overflow)?;
        let result = (index as u128)
            .checked_add(increment)
            .ok_or(Error::Overflow)?;
        i128::try_from(result).map_err(|_| Error::Overflow)
}

fn accrue_pool(env: &Env) -> Result<InterestIndices, Error> {
        let now = env.ledger().timestamp();
        let mut indices = get_interest_indices(env);
        if now <= indices.last_accrual_timestamp {
            return Ok(indices);
        }
        let elapsed = now - indices.last_accrual_timestamp;
        let utilization = calculate_utilization_rate(
            get_total_deposited(env),
            get_total_borrowed(env),
        );
        let utilization_bps = utilization.clamp(0, 10_000) as u32;
        let config = get_interest_rate_config(env);
        let rate = calculate_two_kink_rate(utilization_bps, &config)?;
        let old_borrow_index = indices.borrow_index;
        indices.borrow_index =
            calculate_compounded_index(old_borrow_index, rate, 10_000, elapsed)?;
        indices.liquidity_index = calculate_compounded_index(
            indices.liquidity_index,
            rate,
            utilization_bps,
            elapsed,
        )?;
        let new_total_borrowed = (get_total_borrowed(env) as u128)
            .checked_mul(indices.borrow_index as u128)
            .and_then(|v| v.checked_div(old_borrow_index as u128))
            .ok_or(Error::Overflow)?;
        let new_total_borrowed =
            i128::try_from(new_total_borrowed).map_err(|_| Error::Overflow)?;
        set_total_borrowed(env, new_total_borrowed);
        indices.last_accrual_timestamp = now;
        set_interest_indices(env, &indices);
        Ok(indices)
}

fn refresh_position(pos: &mut UserPosition, current_borrow_index: i128) -> Result<(), Error> {
        if pos.borrow_index <= 0 || pos.borrow_index == current_borrow_index {
            pos.borrow_index = current_borrow_index;
            return Ok(());
        }
        pos.borrowed = pos
            .borrowed
            .checked_mul(current_borrow_index)
            .and_then(|v| v.checked_div(pos.borrow_index))
            .ok_or(Error::Overflow)?;
        pos.borrow_index = current_borrow_index;
        Ok(())
}

#[cfg(test)]
mod proptest;
#[cfg(test)]
mod test;
