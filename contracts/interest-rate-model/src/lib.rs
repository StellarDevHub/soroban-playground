#![no_std]

mod math;
mod storage;
mod types;

#[cfg(test)]
mod proptest;
#[cfg(test)]
mod test;

use crate::math::{
    compute_exponential_rate, compute_linear_rate, compute_two_kink_rate,
    compute_utilization_bps,
};
use crate::storage::{
    add_snapshot, clear_pending_config, get_admin, get_config, get_last_update, get_pending_config,
    set_admin, set_config, set_last_update, set_pending_config, set_tiers,
};
use crate::types::{CurveType, Error, InterestRateConfig, PendingConfig, RateQuery, RateSnapshot, RateTier};
use soroban_sdk::{contract, contractimpl, symbol_short, Address, Env, Vec};

/// Governance timelock for parameter changes.
pub const PARAM_TIMELOCK_SECS: u64 = 86_400;

/// Economic sanity bounds (basis points).
pub const MIN_BASE_RATE_BPS: u32 = 0;
pub const MAX_BASE_RATE_BPS: u32 = 2_000; // 20%
pub const MIN_MULTIPLIER_BPS: u32 = 100;
pub const MAX_MULTIPLIER_BPS: u32 = 50_000; // 500%
pub const MIN_MAX_RATE_BPS: u32 = 100;
pub const MAX_MAX_RATE_BPS: u32 = 10_000; // 100%

/// Maximum per-tuning delta for any rate parameter (bps).
pub const MAX_DELTA_BPS: u32 = 500; // 5%

#[contract]
pub struct InterestRateModel;

#[contractimpl]
impl InterestRateModel {
    pub fn initialize(
        env: Env,
        admin: Address,
        base_rate_bps: u32,
        multiplier_bps: u32,
        max_rate_bps: u32,
        curve: CurveType,
    ) {
        if storage::is_initialized(&env) {
            panic!("Already initialized");
        }
        admin.require_auth();
        let config = InterestRateConfig {
            base_rate_bps,
            multiplier_bps,
            max_rate_bps,
            curve_type: curve,
            optimal_utilization_bps: 0,
            slope_2_bps: 0,
        };
        Self::validate_config_bounds(&config).expect("Invalid config bounds");
        set_admin(&env, &admin);
        set_config(&env, &config);
        storage::set_initialized(&env);
        set_last_update(&env, env.ledger().timestamp());
    }

    /// Initialise the standard two-kink variable-borrow-rate model.
    pub fn initialize_two_kink(
        env: Env,
        admin: Address,
        base_rate_bps: u32,
        optimal_utilization_bps: u32,
        slope_1_bps: u32,
        slope_2_bps: u32,
        max_rate_bps: u32,
    ) -> Result<(), Error> {
        if storage::is_initialized(&env) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        let config = InterestRateConfig {
            base_rate_bps,
            multiplier_bps: slope_1_bps,
            max_rate_bps,
            curve_type: CurveType::TwoKink,
            optimal_utilization_bps,
            slope_2_bps,
        };
        Self::validate_config_bounds(&config)?;
        set_admin(&env, &admin);
        set_config(&env, &config);
        storage::set_initialized(&env);
        set_last_update(&env, env.ledger().timestamp());
        Ok(())
    }

    pub fn compute_rate(
        env: Env,
        borrowed: i128,
        total_available: i128,
    ) -> Result<RateQuery, Error> {
        let config = get_config(&env).ok_or(Error::NotInitialized)?;

        // Compute utilization and the current rate with safe-math helpers so
        // that overflow / division-by-zero surface as contract errors instead
        // of panicking or silently wrapping.
        let utilization_bps = compute_utilization_bps(borrowed, total_available)?;

        let curve_utilization_bps = if config.curve_type == CurveType::TwoKink {
            utilization_bps.min(10_000)
        } else {
            utilization_bps
        };
        let current_rate = match config.curve_type {
            CurveType::Linear => compute_linear_rate(
                config.base_rate_bps,
                config.multiplier_bps,
                curve_utilization_bps,
                config.max_rate_bps,
            )?,
            CurveType::Exponential => compute_exponential_rate(
                config.base_rate_bps,
                config.multiplier_bps,
                utilization_bps,
                config.max_rate_bps,
            )?,
            CurveType::TwoKink => compute_two_kink_rate(
                config.base_rate_bps,
                config.optimal_utilization_bps,
                config.multiplier_bps,
                config.slope_2_bps,
                curve_utilization_bps,
                config.max_rate_bps,
            )?,
        };

        let projected = None;

        // record snapshot
        let snapshot = RateSnapshot {
            timestamp: env.ledger().timestamp(),
            rate_bps: current_rate,
            utilization_bps,
        };
        add_snapshot(&env, &snapshot);
        set_last_update(&env, env.ledger().timestamp());

        Ok(RateQuery {
            current_rate_bps: current_rate,
            utilization_bps,
            projected_rate_bps: projected,
        })
    }

    /// Return the borrow APY for an explicit utilization value.
    pub fn get_borrow_rate(env: Env, utilization_bps: u32) -> Result<u32, Error> {
        let config = get_config(&env).ok_or(Error::NotInitialized)?;
        if utilization_bps > 10_000 {
            return Err(Error::InvalidUtilization);
        }
        match config.curve_type {
            CurveType::Linear => compute_linear_rate(
                config.base_rate_bps,
                config.multiplier_bps,
                utilization_bps,
                config.max_rate_bps,
            ),
            CurveType::Exponential => compute_exponential_rate(
                config.base_rate_bps,
                config.multiplier_bps,
                utilization_bps,
                config.max_rate_bps,
            ),
            CurveType::TwoKink => compute_two_kink_rate(
                config.base_rate_bps,
                config.optimal_utilization_bps,
                config.multiplier_bps,
                config.slope_2_bps,
                utilization_bps,
                config.max_rate_bps,
            ),
        }
    }

    /// Propose a new rate configuration. Enforces bounds and max delta limits,
    /// then schedules the change behind a timelock so integrators can react.
    pub fn propose_config(
        env: Env,
        admin: Address,
        base_rate_bps: u32,
        multiplier_bps: u32,
        max_rate_bps: u32,
        curve: CurveType,
    ) -> Result<u64, Error> {
        let stored_admin = get_admin(&env).ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        admin.require_auth();

        let current = get_config(&env).ok_or(Error::NotInitialized)?;
        let new_config = InterestRateConfig {
            base_rate_bps,
            multiplier_bps,
            max_rate_bps,
            curve_type: curve,
            optimal_utilization_bps: 0,
            slope_2_bps: 0,
        };

        Self::validate_config_bounds(&new_config)?;
        Self::validate_delta(&current, &new_config)?;

        let activate_at = env
            .ledger()
            .timestamp()
            .checked_add(PARAM_TIMELOCK_SECS)
            .ok_or(Error::Overflow)?;

        let pending = PendingConfig {
            config: new_config.clone(),
            activate_at,
            proposed_by: admin.clone(),
        };
        set_pending_config(&env, &pending);

        env.events().publish(
            (symbol_short!("proposed"),),
            (
                admin,
                new_config.base_rate_bps,
                new_config.multiplier_bps,
                new_config.max_rate_bps,
                activate_at,
            ),
        );

        Ok(activate_at)
    }

    /// Apply a previously proposed configuration after the timelock expires.
    pub fn apply_config(env: Env, admin: Address) -> Result<InterestRateConfig, Error> {
        let stored_admin = get_admin(&env).ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        admin.require_auth();

        let pending = get_pending_config(&env).ok_or(Error::NoPendingConfig)?;
        let now = env.ledger().timestamp();
        if now < pending.activate_at {
            return Err(Error::TimelockNotExpired);
        }

        // Re-validate at apply time for defense in depth.
        Self::validate_config_bounds(&pending.config)?;
        let current = get_config(&env).ok_or(Error::NotInitialized)?;
        Self::validate_delta(&current, &pending.config)?;

        set_config(&env, &pending.config);
        clear_pending_config(&env);
        set_last_update(&env, now);

        env.events().publish(
            (symbol_short!("applied"),),
            (
                pending.config.base_rate_bps,
                pending.config.multiplier_bps,
                pending.config.max_rate_bps,
                now,
            ),
        );

        Ok(pending.config)
    }

    /// Cancel a pending config proposal. Admin only.
    pub fn cancel_pending_config(env: Env, admin: Address) -> Result<(), Error> {
        let stored_admin = get_admin(&env).ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        admin.require_auth();
        if get_pending_config(&env).is_none() {
            return Err(Error::NoPendingConfig);
        }
        clear_pending_config(&env);
        env.events().publish((symbol_short!("canceled"),), admin);
        Ok(())
    }

    pub fn get_pending_config(env: Env) -> Option<PendingConfig> {
        get_pending_config(&env)
    }

    pub fn set_tiered_rates(env: Env, admin: Address, tiers: Vec<RateTier>) {
        let stored_admin = get_admin(&env).expect("Not initialized");
        if admin != stored_admin {
            panic!("Unauthorized: caller is not the admin");
        }
        admin.require_auth();
        // basic validation
        let max = tiers.len();
        if max > 20 {
            panic!("Too many tiers");
        }
        // ensure thresholds ascending
        let mut prev: u32 = 0;
        for i in 0..tiers.len() {
            let t = tiers.get(i).unwrap();
            if t.threshold_bps <= prev {
                panic!("Invalid tier threshold");
            }
            prev = t.threshold_bps;
        }
        set_tiers(&env, &tiers);
    }

    pub fn get_config(env: Env) -> Option<InterestRateConfig> {
        get_config(&env)
    }

    pub fn last_update(env: Env) -> u64 {
        get_last_update(&env)
    }

    fn validate_config_bounds(config: &InterestRateConfig) -> Result<(), Error> {
        if config.base_rate_bps < MIN_BASE_RATE_BPS || config.base_rate_bps > MAX_BASE_RATE_BPS {
            return Err(Error::ParamOutOfBounds);
        }
        if config.multiplier_bps < MIN_MULTIPLIER_BPS || config.multiplier_bps > MAX_MULTIPLIER_BPS
        {
            return Err(Error::ParamOutOfBounds);
        }
        if config.max_rate_bps < MIN_MAX_RATE_BPS || config.max_rate_bps > MAX_MAX_RATE_BPS {
            return Err(Error::ParamOutOfBounds);
        }
        if config.base_rate_bps > config.max_rate_bps {
            return Err(Error::ParamOutOfBounds);
        }
        if config.curve_type == CurveType::TwoKink {
            if config.optimal_utilization_bps == 0
                || config.optimal_utilization_bps >= 10_000
                || config.slope_2_bps == 0
                || config.slope_2_bps > MAX_MULTIPLIER_BPS
            {
                return Err(Error::ParamOutOfBounds);
            }
        }
        Ok(())
    }

    fn validate_delta(current: &InterestRateConfig, next: &InterestRateConfig) -> Result<(), Error> {
        let base_delta = current.base_rate_bps.abs_diff(next.base_rate_bps);
        let mult_delta = current.multiplier_bps.abs_diff(next.multiplier_bps);
        let max_delta = current.max_rate_bps.abs_diff(next.max_rate_bps);
        if base_delta > MAX_DELTA_BPS || mult_delta > MAX_DELTA_BPS || max_delta > MAX_DELTA_BPS {
            return Err(Error::DeltaTooLarge);
        }
        Ok(())
    }
}
