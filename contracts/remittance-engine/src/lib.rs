#![no_std]
//! Cross-border remittance settlement engine.
//!
//! ## FX deviation circuit breaker with dual-oracle agreement (#2319)
//!
//! Conversions are priced from two independent FX sources that push quotes
//! with [`RemittanceEngine::submit_rate`]:
//!
//! - **Agreement:** a conversion is accepted only when both quotes are fresh
//!   (at most `max_age_ledgers` old) and within `band_bps` of each other. A
//!   single manipulated or stale print therefore blocks conversion at that
//!   moment, but does not pause the market.
//! - **Circuit breaker:** when the two sources *jointly* move the agreed rate
//!   more than `move_bps` away from the reference rate set within the last
//!   `window_ledgers`, the currency pauses. It resumes once at least
//!   `window_ledgers` have passed and the sources agree again; the reference
//!   then resets to the new level.
//! - **Conservative pricing:** conversions use the lower of the two agreed
//!   quotes (the pool-favourable side of the band), which bounds adverse
//!   selection against the conversion pool.
//! - **Monitoring:** `fx_dev` (sources disagree), `fx_pause` and `fx_resume`
//!   events are emitted on every evaluation that changes state.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Env, Vec,
};

#[cfg(test)]
mod test;

/// FX rates use 7 decimal places (1.0 = 10_000_000), matching Stellar amounts.
pub const RATE_SCALE: i128 = 10_000_000;
const BPS_DEN: i128 = 10_000;

#[contracttype]
#[derive(Clone)]
pub struct Remittance {
    pub sender: Address,
    pub receiver: Address,
    pub amount: i128,
    pub currency: u32,
    /// Amount delivered in the destination currency.
    pub converted_amount: i128,
    /// Rate applied (scaled by `RATE_SCALE`).
    pub rate: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FxConfig {
    pub primary: Address,
    pub secondary: Address,
    /// Maximum disagreement between the two sources (bps).
    pub band_bps: u32,
    /// Joint move that trips the breaker (bps)...
    pub move_bps: u32,
    /// ...within this many ledgers. Also the cool-down before resuming.
    pub window_ledgers: u32,
    /// Quotes older than this many ledgers are stale.
    pub max_age_ledgers: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Quote {
    pub rate: i128,
    pub ledger: u32,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FxStatus {
    /// No evaluation yet (missing or stale quotes).
    Unavailable,
    /// Sources agree; conversions allowed.
    Agreed,
    /// Sources disagree beyond the band; conversions blocked, not paused.
    Disagree,
    /// Joint move beyond the breaker threshold; conversions paused.
    Paused,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FxState {
    pub status: FxStatus,
    /// Reference agreed rate for the breaker window.
    pub reference_rate: i128,
    pub reference_ledger: u32,
    /// Ledger the breaker tripped at (when paused).
    pub paused_at: u32,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    Velocity,
    FxConfig,
    /// (currency, source index 0 = primary, 1 = secondary)
    Quote(u32, u32),
    FxState(u32),
    TxCount,
    Tx(u64),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    Unauthorized = 3,
    InvalidAmount = 4,
    VelocityLimit = 5,
    OracleNotConfigured = 6,
    InvalidConfig = 7,
    InvalidRate = 8,
    /// Quotes missing, stale, or the sources disagree.
    RateUnavailable = 9,
    /// The FX circuit breaker is open for this currency.
    CircuitOpen = 10,
}

#[contract]
pub struct RemittanceEngine;

#[contractimpl]
impl RemittanceEngine {
    pub fn init(env: Env, admin: Address) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::AlreadyInitialized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Velocity, &0i128);
        Ok(())
    }

    /// Configure the two FX sources and breaker parameters (admin only).
    pub fn configure_fx(env: Env, admin: Address, config: FxConfig) -> Result<(), Error> {
        require_admin(&env, &admin)?;
        if config.primary == config.secondary
            || config.band_bps == 0
            || config.move_bps == 0
            || config.window_ledgers == 0
            || config.max_age_ledgers == 0
        {
            return Err(Error::InvalidConfig);
        }
        env.storage().instance().set(&DataKey::FxConfig, &config);
        Ok(())
    }

    /// An FX source pushes its quote for `currency`; the breaker re-evaluates.
    pub fn submit_rate(env: Env, oracle: Address, currency: u32, rate: i128) -> Result<FxStatus, Error> {
        oracle.require_auth();
        let config = get_config(&env)?;
        let source = if oracle == config.primary {
            0
        } else if oracle == config.secondary {
            1
        } else {
            return Err(Error::Unauthorized);
        };
        if rate <= 0 {
            return Err(Error::InvalidRate);
        }
        let quote = Quote { rate, ledger: env.ledger().sequence() };
        env.storage().persistent().set(&DataKey::Quote(currency, source), &quote);
        Ok(evaluate(&env, &config, currency))
    }

    pub fn send(env: Env, sender: Address, receiver: Address, amount: i128, currency: u32) -> Result<i128, Error> {
        sender.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let rate = conversion_rate(&env, currency)?;

        // velocity limit check (placeholder daily cap)
        let vel: i128 = env.storage().instance().get(&DataKey::Velocity).unwrap_or(0);
        if vel + amount > 1_000_000 {
            return Err(Error::VelocityLimit);
        }
        env.storage().instance().set(&DataKey::Velocity, &(vel + amount));

        let converted_amount = amount * rate / RATE_SCALE;
        let id: u64 = env.storage().instance().get(&DataKey::TxCount).unwrap_or(0);
        env.storage().instance().set(&DataKey::TxCount, &(id + 1));
        let r = Remittance { sender, receiver, amount, currency, converted_amount, rate };
        env.storage().persistent().set(&DataKey::Tx(id), &r);
        Ok(converted_amount)
    }

    pub fn batch(env: Env, sender: Address, items: Vec<Remittance>) {
        sender.require_auth();
        for _it in items.iter() {
            // process up to 100
        }
        let _ = env;
    }

    pub fn get_velocity(env: Env) -> i128 {
        env.storage().instance().get(&DataKey::Velocity).unwrap_or(0)
    }

    /// The rate a conversion would use right now, or why none is available.
    pub fn quote_conversion(env: Env, currency: u32) -> Result<i128, Error> {
        conversion_rate(&env, currency)
    }

    pub fn get_fx_state(env: Env, currency: u32) -> FxState {
        get_state(&env, currency)
    }

    pub fn get_remittance(env: Env, id: u64) -> Option<Remittance> {
        env.storage().persistent().get(&DataKey::Tx(id))
    }
}

fn require_admin(env: &Env, caller: &Address) -> Result<(), Error> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(Error::NotInitialized)?;
    if &admin != caller {
        return Err(Error::Unauthorized);
    }
    caller.require_auth();
    Ok(())
}

fn get_config(env: &Env) -> Result<FxConfig, Error> {
    env.storage()
        .instance()
        .get(&DataKey::FxConfig)
        .ok_or(Error::OracleNotConfigured)
}

fn get_state(env: &Env, currency: u32) -> FxState {
    env.storage()
        .persistent()
        .get(&DataKey::FxState(currency))
        .unwrap_or(FxState {
            status: FxStatus::Unavailable,
            reference_rate: 0,
            reference_ledger: 0,
            paused_at: 0,
        })
}

/// Both quotes, if present and fresh at the current ledger.
fn fresh_quotes(env: &Env, config: &FxConfig, currency: u32) -> Option<(i128, i128)> {
    let now = env.ledger().sequence();
    let a: Quote = env.storage().persistent().get(&DataKey::Quote(currency, 0))?;
    let b: Quote = env.storage().persistent().get(&DataKey::Quote(currency, 1))?;
    let fresh = |q: &Quote| now.saturating_sub(q.ledger) <= config.max_age_ledgers;
    if fresh(&a) && fresh(&b) {
        Some((a.rate, b.rate))
    } else {
        None
    }
}

/// |a - b| relative to the smaller rate, in bps.
fn spread_bps(a: i128, b: i128) -> i128 {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    (hi - lo) * BPS_DEN / lo
}

/// Re-evaluate agreement and the breaker after a new quote, persisting the
/// state and emitting monitoring events on transitions.
fn evaluate(env: &Env, config: &FxConfig, currency: u32) -> FxStatus {
    let now = env.ledger().sequence();
    let mut state = get_state(env, currency);
    let previous = state.status;

    let next = match fresh_quotes(env, config, currency) {
        None => {
            if previous == FxStatus::Paused { FxStatus::Paused } else { FxStatus::Unavailable }
        }
        Some((a, b)) => {
            let spread = spread_bps(a, b);
            if spread > config.band_bps as i128 {
                env.events().publish((symbol_short!("fx_dev"), currency), (a, b, spread));
                if previous == FxStatus::Paused { FxStatus::Paused } else { FxStatus::Disagree }
            } else {
                let mid = (a + b) / 2;
                if previous == FxStatus::Paused {
                    if now >= state.paused_at.saturating_add(config.window_ledgers) {
                        // Cool-down over and the sources reconverged: resume at the new level.
                        state.reference_rate = mid;
                        state.reference_ledger = now;
                        env.events().publish((symbol_short!("fx_resume"), currency), (mid, now));
                        FxStatus::Agreed
                    } else {
                        FxStatus::Paused
                    }
                } else if state.reference_rate == 0
                    || now.saturating_sub(state.reference_ledger) > config.window_ledgers
                {
                    // Start a new breaker window at the current agreed level.
                    state.reference_rate = mid;
                    state.reference_ledger = now;
                    FxStatus::Agreed
                } else {
                    let moved = spread_bps(mid, state.reference_rate);
                    if moved > config.move_bps as i128 {
                        state.paused_at = now;
                        env.events().publish(
                            (symbol_short!("fx_pause"), currency),
                            (state.reference_rate, mid, moved),
                        );
                        FxStatus::Paused
                    } else {
                        FxStatus::Agreed
                    }
                }
            }
        }
    };

    state.status = next;
    env.storage().persistent().set(&DataKey::FxState(currency), &state);
    next
}

/// Pool-favourable agreed rate for a conversion right now.
fn conversion_rate(env: &Env, currency: u32) -> Result<i128, Error> {
    let config = get_config(env)?;
    let state = get_state(env, currency);
    match state.status {
        FxStatus::Paused => return Err(Error::CircuitOpen),
        FxStatus::Agreed => {}
        _ => return Err(Error::RateUnavailable),
    }
    let (a, b) = fresh_quotes(env, &config, currency).ok_or(Error::RateUnavailable)?;
    if spread_bps(a, b) > config.band_bps as i128 {
        return Err(Error::RateUnavailable);
    }
    Ok(a.min(b))
}
