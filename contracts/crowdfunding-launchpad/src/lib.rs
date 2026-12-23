// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

//! # Multi-Stage Crowdfunding Launchpad with Fair-Launch Anti-Bot Protections
//!
//! Resolves issue #1822 [SC-26]:
//! Multi-tier crowdfunding launchpad contract with fair-launch anti-bot
//! protections, per-wallet purchase limits, dynamic pricing curves, and
//! automated refund escrows.
//!
//! ## Sale Phases
//! 1. **Whitelist Private Round** – only whitelisted wallets, tightest caps.
//! 2. **Public Round** – open to all wallets, per-wallet caps enforced.
//! 3. **Liquidity Seeding** – soft-cap confirmed; contributions seed a DEX pool.
//!
//! ## Anti-Bot Cooldown
//! Consecutive purchases from the same account within `cooldown_ledgers`
//! ledgers are rejected.
//!
//! ## Escrow & Refunds (pull payments, #2320)
//! Contributions are transferred into the contract and held in escrow.
//! Refunds are never pushed in a loop: `finalize` records a refund pool and
//! every contributor withdraws their own share with `claim_refund`, so a
//! reverting or expensive receiver can only fail its own claim.
//!
//! - Soft-cap missed: each contributor reclaims their full contribution.
//! - Oversubscribed (the final tranche pushed `total_raised` past the
//!   hard-cap): the excess is refunded pro-rata to *every* contributor,
//!   `contribution * excess / total_raised`, rounded down. Each share depends
//!   only on the snapshot taken at `finalize`, never on claim order; the
//!   rounding remainder (less than one unit per contributor) stays in the pool.
//!
//! Claims stay open for `REFUND_CLAIM_WINDOW_LEDGERS` after finalization.
//! Afterwards the admin can `sweep_unclaimed` the rest of the pool (unclaimed
//! shares plus the rounding remainder) to the treasury.
//!
//! ## Dynamic Pricing
//! Price per token (in stroops) increases linearly with total raised:
//! `price = base_price + (total_raised / price_step) * price_increment`

#![no_std]

#[cfg(test)]
mod test;

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env, Map,
    Symbol,
};

// ── Constants ─────────────────────────────────────────────────────────────────

/// Maximum basis-point cap per wallet in Whitelist phase (10 % of hard-cap).
const WL_CAP_BPS: i128 = 1_000;
/// Maximum basis-point cap per wallet in Public phase (5 % of hard-cap).
const PUBLIC_CAP_BPS: i128 = 500;
/// Basis-point denominator.
const BPS_DEN: i128 = 10_000;
/// How long refunds can be claimed after finalization (~7 days at 5 s/ledger).
pub const REFUND_CLAIM_WINDOW_LEDGERS: u32 = 120_960;

// ── Storage keys ──────────────────────────────────────────────────────────────

const KEY_CONFIG: Symbol = symbol_short!("CONFIG");
const KEY_STATE: Symbol = symbol_short!("STATE");
const KEY_CONTRIB: Symbol = symbol_short!("CONTRIB");
const KEY_COOLDOWN: Symbol = symbol_short!("COOLDOWN");
const KEY_WHITELIST: Symbol = symbol_short!("WL");
const KEY_REFUND_POOL: Symbol = symbol_short!("RPOOL");
const KEY_CLAIMED: Symbol = symbol_short!("CLAIMED");
const KEY_TREASURY: Symbol = symbol_short!("TREASURY");

// ── Types ─────────────────────────────────────────────────────────────────────

/// Sale phase progression.
#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Phase {
    /// Whitelist-only private round.
    Whitelist = 0,
    /// Open public round.
    Public = 1,
    /// Soft-cap reached; liquidity seeding active.
    LiquiditySeed = 2,
    /// Campaign concluded successfully.
    Finalized = 3,
    /// Campaign failed; refunds available.
    Refunding = 4,
}

/// Immutable campaign configuration (set at initialization).
#[contracttype]
#[derive(Clone, Debug)]
pub struct Config {
    /// Campaign administrator / owner.
    pub admin: Address,
    /// Token being sold (SAC address).
    pub sale_token: Address,
    /// Token accepted as payment (e.g. XLM wrapped SAC).
    pub payment_token: Address,
    /// Soft-cap in payment token units (must raise at least this much).
    pub soft_cap: i128,
    /// Hard-cap in payment token units (campaign ends when reached).
    pub hard_cap: i128,
    /// Base price in payment-token units per 1 sale-token (7-decimal precision).
    pub base_price: i128,
    /// Every time `total_raised` crosses another `price_step`, price increases
    /// by `price_increment`.
    pub price_step: i128,
    pub price_increment: i128,
    /// Ledger sequence at which the Whitelist phase opens.
    pub wl_start_ledger: u32,
    /// Ledger sequence at which the Public phase opens.
    pub public_start_ledger: u32,
    /// Ledger sequence at which contributions close (deadline).
    pub deadline_ledger: u32,
    /// Minimum ledger gap between consecutive purchases from the same wallet.
    pub cooldown_ledgers: u32,
}

/// Mutable campaign state (updated during the campaign).
#[contracttype]
#[derive(Clone, Debug)]
pub struct State {
    pub phase: Phase,
    pub total_raised: i128,
    pub total_tokens_sold: i128,
}

/// Refund pool snapshot taken at `finalize` (#2320).
///
/// A contributor's share is `contribution * refundable / total_at_close`;
/// for a failed raise `refundable == total_at_close`, so the share is the
/// full contribution.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundPool {
    /// Total amount owed back to contributors.
    pub refundable: i128,
    /// `total_raised` when the campaign was finalized.
    pub total_at_close: i128,
    /// Last ledger on which refunds can be claimed.
    pub claim_deadline_ledger: u32,
    /// Sum of all refunds claimed so far.
    pub claimed_total: i128,
    /// Set once the unclaimed remainder has been swept to the treasury.
    pub swept: bool,
}

// ── Errors ────────────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    /// Current ledger is before the Whitelist phase open.
    TooEarly = 4,
    /// Current ledger is past the campaign deadline.
    DeadlinePassed = 5,
    /// Caller is not on the whitelist (Whitelist phase).
    NotWhitelisted = 6,
    /// Contribution would exceed per-wallet allocation cap.
    AllocationCapExceeded = 7,
    /// Caller purchased too recently (anti-bot cooldown active).
    CooldownActive = 8,
    /// Contribution amount is zero or negative.
    InvalidAmount = 9,
    /// Hard-cap already reached.
    HardCapReached = 10,
    /// Soft-cap was met; refunds are not available.
    SoftCapMet = 11,
    /// Soft-cap was not met; campaign must be finalized as Refunding first.
    SoftCapNotMet = 12,
    /// Nothing contributed by this address; no refund available.
    NothingToRefund = 13,
    /// Campaign deadline has not passed yet; cannot finalize.
    DeadlineNotReached = 14,
    /// Campaign is not in the expected phase for this operation.
    WrongPhase = 15,
    Overflow = 16,
    /// The refund claim window has closed (or the pool was swept).
    ClaimWindowClosed = 17,
    /// The refund claim window is still open; cannot sweep yet.
    ClaimWindowOpen = 18,
    /// The refund pool was already swept, or nothing is left in it.
    NothingToSweep = 19,
}

// ── Contract ──────────────────────────────────────────────────────────────────

#[contract]
pub struct CrowdfundingLaunchpad;

#[contractimpl]
impl CrowdfundingLaunchpad {
    // ── Admin: Initialize ────────────────────────────────────────────────────

    /// Initialize the launchpad campaign.
    ///
    /// Must be called once before any other function.
    pub fn initialize(env: Env, config: Config) -> Result<(), Error> {
        if env.storage().instance().has(&KEY_CONFIG) {
            return Err(Error::AlreadyInitialized);
        }
        config.admin.require_auth();

        let state = State {
            phase: Phase::Whitelist,
            total_raised: 0,
            total_tokens_sold: 0,
        };

        env.storage().instance().set(&KEY_CONFIG, &config);
        env.storage().instance().set(&KEY_STATE, &state);

        env.events().publish(
            (symbol_short!("init"),),
            (
                config.soft_cap,
                config.hard_cap,
                config.wl_start_ledger,
                config.deadline_ledger,
            ),
        );
        Ok(())
    }

    // ── Admin: Whitelist management ──────────────────────────────────────────

    /// Add or remove an address from the whitelist.
    pub fn set_whitelist(
        env: Env,
        caller: Address,
        account: Address,
        allowed: bool,
    ) -> Result<(), Error> {
        caller.require_auth();
        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        if caller != config.admin {
            return Err(Error::Unauthorized);
        }

        let mut wl: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&KEY_WHITELIST)
            .unwrap_or_else(|| Map::new(&env));
        wl.set(account.clone(), allowed);
        env.storage().instance().set(&KEY_WHITELIST, &wl);

        env.events()
            .publish((symbol_short!("wl"),), (account, allowed));
        Ok(())
    }

    // ── Admin: Advance phase ─────────────────────────────────────────────────

    /// Manually advance from Whitelist → Public phase (admin only).
    /// Can be called early; the `public_start_ledger` also auto-triggers the
    /// phase inside `contribute`.
    pub fn advance_to_public(env: Env, caller: Address) -> Result<(), Error> {
        caller.require_auth();
        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        if caller != config.admin {
            return Err(Error::Unauthorized);
        }
        let mut state: State = env.storage().instance().get(&KEY_STATE).unwrap();
        if state.phase != Phase::Whitelist {
            return Err(Error::WrongPhase);
        }
        state.phase = Phase::Public;
        env.storage().instance().set(&KEY_STATE, &state);
        env.events()
            .publish((symbol_short!("phase"),), Phase::Public);
        Ok(())
    }

    // ── Contribute ───────────────────────────────────────────────────────────

    /// Contribute `amount` of payment tokens to the campaign.
    ///
    /// Enforces phase access, anti-bot cooldown, and per-wallet allocation caps.
    /// Tokens are transferred into escrow (this contract).
    pub fn contribute(env: Env, contributor: Address, amount: i128) -> Result<i128, Error> {
        contributor.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        let mut state: State = env.storage().instance().get(&KEY_STATE).unwrap();

        let ledger = env.ledger().sequence();

        // ── Deadline check ───────────────────────────────────────────────────
        if ledger > config.deadline_ledger {
            return Err(Error::DeadlinePassed);
        }
        if ledger < config.wl_start_ledger {
            return Err(Error::TooEarly);
        }

        // ── Hard-cap check ───────────────────────────────────────────────────
        if state.total_raised >= config.hard_cap {
            return Err(Error::HardCapReached);
        }

        // ── Phase auto-transition ────────────────────────────────────────────
        if state.phase == Phase::Whitelist && ledger >= config.public_start_ledger {
            state.phase = Phase::Public;
        }

        // ── Phase gate ───────────────────────────────────────────────────────
        if state.phase == Phase::Finalized || state.phase == Phase::Refunding {
            return Err(Error::WrongPhase);
        }
        if state.phase == Phase::Whitelist {
            let wl: Map<Address, bool> = env
                .storage()
                .instance()
                .get(&KEY_WHITELIST)
                .unwrap_or_else(|| Map::new(&env));
            if !wl.get(contributor.clone()).unwrap_or(false) {
                return Err(Error::NotWhitelisted);
            }
        }

        // ── Anti-bot cooldown ────────────────────────────────────────────────
        let mut cooldowns: Map<Address, u32> = env
            .storage()
            .instance()
            .get(&KEY_COOLDOWN)
            .unwrap_or_else(|| Map::new(&env));
        if let Some(last_ledger) = cooldowns.get(contributor.clone()) {
            if ledger < last_ledger + config.cooldown_ledgers {
                return Err(Error::CooldownActive);
            }
        }

        // ── Per-wallet allocation cap ────────────────────────────────────────
        let mut contributions: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&KEY_CONTRIB)
            .unwrap_or_else(|| Map::new(&env));
        let existing = contributions.get(contributor.clone()).unwrap_or(0i128);

        let cap_bps = if state.phase == Phase::Whitelist {
            WL_CAP_BPS
        } else {
            PUBLIC_CAP_BPS
        };
        let wallet_cap = config.hard_cap * cap_bps / BPS_DEN;
        let new_total = existing.checked_add(amount).ok_or(Error::Overflow)?;
        if new_total > wallet_cap {
            return Err(Error::AllocationCapExceeded);
        }

        // ── Dynamic price: tokens received for `amount` ──────────────────────
        let price = Self::current_price(&config, state.total_raised);
        // tokens = amount * 10^7 / price  (price in 7-decimal units per token)
        let tokens_received = amount
            .checked_mul(10_000_000)
            .ok_or(Error::Overflow)?
            .checked_div(price)
            .ok_or(Error::Overflow)?;

        // ── Transfer payment into escrow (this contract) ─────────────────────
        // The full amount is taken, even when it pushes `total_raised` past
        // the hard-cap: the excess is refunded pro-rata to every contributor
        // after `finalize` (see `claim_refund`), not just to this one.
        token::Client::new(&env, &config.payment_token).transfer(
            &contributor,
            &env.current_contract_address(),
            &amount,
        );

        // ── Update state ─────────────────────────────────────────────────────
        state.total_raised = state
            .total_raised
            .checked_add(amount)
            .ok_or(Error::Overflow)?;
        state.total_tokens_sold = state
            .total_tokens_sold
            .checked_add(tokens_received)
            .ok_or(Error::Overflow)?;

        // Transition to LiquiditySeed if soft_cap reached
        if state.total_raised >= config.soft_cap && state.phase == Phase::Public {
            state.phase = Phase::LiquiditySeed;
            env.events()
                .publish((symbol_short!("phase"),), Phase::LiquiditySeed);
        }

        contributions.set(contributor.clone(), new_total);
        cooldowns.set(contributor.clone(), ledger);

        env.storage().instance().set(&KEY_STATE, &state);
        env.storage().instance().set(&KEY_CONTRIB, &contributions);
        env.storage().instance().set(&KEY_COOLDOWN, &cooldowns);

        env.events().publish(
            (symbol_short!("contrib"),),
            (contributor, amount, tokens_received, state.total_raised),
        );

        Ok(tokens_received)
    }

    // ── Finalize ─────────────────────────────────────────────────────────────

    /// Finalize the campaign after the deadline.
    ///
    /// - If `total_raised >= soft_cap`: marks Finalized and emits a liquidity
    ///   seed event (off-chain handler deposits funds into a DEX pool).
    /// - If `total_raised < soft_cap`: marks Refunding so contributors can
    ///   reclaim their funds.
    pub fn finalize(env: Env, caller: Address) -> Result<Phase, Error> {
        caller.require_auth();
        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        if caller != config.admin {
            return Err(Error::Unauthorized);
        }

        let ledger = env.ledger().sequence();
        if ledger <= config.deadline_ledger {
            return Err(Error::DeadlineNotReached);
        }

        let mut state: State = env.storage().instance().get(&KEY_STATE).unwrap();
        if state.phase == Phase::Finalized || state.phase == Phase::Refunding {
            return Ok(state.phase);
        }

        let claim_deadline_ledger = ledger.saturating_add(REFUND_CLAIM_WINDOW_LEDGERS);
        if state.total_raised >= config.soft_cap {
            state.phase = Phase::Finalized;
            // Oversubscribed: the excess over the hard-cap is owed back pro-rata.
            let excess = state.total_raised - config.hard_cap;
            if excess > 0 {
                Self::open_refund_pool(&env, excess, state.total_raised, claim_deadline_ledger);
            }
            env.events().publish(
                (symbol_short!("finalize"),),
                (state.total_raised, state.total_tokens_sold),
            );
            // Off-chain: move funds to DEX liquidity pool
            env.events().publish(
                (symbol_short!("liq_seed"),),
                (state.total_raised, config.payment_token.clone()),
            );
        } else {
            state.phase = Phase::Refunding;
            // Failed raise: everything is owed back.
            if state.total_raised > 0 {
                Self::open_refund_pool(
                    &env,
                    state.total_raised,
                    state.total_raised,
                    claim_deadline_ledger,
                );
            }
            env.events().publish(
                (symbol_short!("refunding"),),
                (state.total_raised, config.soft_cap),
            );
        }

        env.storage().instance().set(&KEY_STATE, &state);
        Ok(state.phase)
    }

    // ── Refunds (pull payments, #2320) ───────────────────────────────────────

    /// Claim a full refund if the campaign failed (Refunding phase).
    ///
    /// Kept for compatibility; equivalent to `claim_refund` in that phase.
    pub fn refund(env: Env, contributor: Address) -> Result<i128, Error> {
        contributor.require_auth();
        let state: State = env
            .storage()
            .instance()
            .get(&KEY_STATE)
            .ok_or(Error::NotInitialized)?;
        if state.phase != Phase::Refunding {
            return Err(Error::SoftCapMet);
        }
        Self::claim(&env, &contributor)
    }

    /// Withdraw the caller's own refund: the full contribution after a failed
    /// raise, or their pro-rata share of the excess after an oversubscribed
    /// one. Each contributor claims independently; nothing loops over
    /// receivers, so one failing receiver cannot block anyone else.
    pub fn claim_refund(env: Env, contributor: Address) -> Result<i128, Error> {
        contributor.require_auth();
        Self::claim(&env, &contributor)
    }

    /// Sweep everything left in the refund pool (unclaimed shares and the
    /// rounding remainder) to the treasury once the claim window has closed.
    /// Admin only.
    pub fn sweep_unclaimed(env: Env, caller: Address) -> Result<i128, Error> {
        caller.require_auth();
        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        if caller != config.admin {
            return Err(Error::Unauthorized);
        }
        let mut pool: RefundPool = env
            .storage()
            .instance()
            .get(&KEY_REFUND_POOL)
            .ok_or(Error::NothingToSweep)?;
        if pool.swept {
            return Err(Error::NothingToSweep);
        }
        if env.ledger().sequence() <= pool.claim_deadline_ledger {
            return Err(Error::ClaimWindowOpen);
        }

        let amount = pool.refundable - pool.claimed_total;
        pool.swept = true;
        env.storage().instance().set(&KEY_REFUND_POOL, &pool);

        let treasury = Self::treasury_of(&env, &config);
        if amount > 0 {
            token::Client::new(&env, &config.payment_token).transfer(
                &env.current_contract_address(),
                &treasury,
                &amount,
            );
        }
        env.events()
            .publish((symbol_short!("sweep"),), (treasury, amount));
        Ok(amount)
    }

    /// Set where swept refunds go (defaults to the admin). Admin only.
    pub fn set_treasury(env: Env, caller: Address, treasury: Address) -> Result<(), Error> {
        caller.require_auth();
        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        if caller != config.admin {
            return Err(Error::Unauthorized);
        }
        env.storage().instance().set(&KEY_TREASURY, &treasury);
        env.events()
            .publish((symbol_short!("treasury"),), treasury);
        Ok(())
    }

    /// The refund pool, once the campaign has been finalized with refunds owed.
    pub fn get_refund_pool(env: Env) -> Option<RefundPool> {
        env.storage().instance().get(&KEY_REFUND_POOL)
    }

    /// What `account` can still claim (0 when nothing is owed or already claimed).
    pub fn claimable_refund(env: Env, account: Address) -> i128 {
        let pool: Option<RefundPool> = env.storage().instance().get(&KEY_REFUND_POOL);
        match pool {
            Some(pool) if !pool.swept && !Self::has_claimed(&env, &account) => {
                Self::share_of(&env, &pool, &account).unwrap_or(0)
            }
            _ => 0,
        }
    }

    // ── Read-only ─────────────────────────────────────────────────────────────

    /// Return the current campaign state.
    pub fn get_state(env: Env) -> Result<State, Error> {
        env.storage()
            .instance()
            .get(&KEY_STATE)
            .ok_or(Error::NotInitialized)
    }

    /// Return the campaign configuration.
    pub fn get_config(env: Env) -> Result<Config, Error> {
        env.storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)
    }

    /// Return how much `account` has contributed.
    pub fn get_contribution(env: Env, account: Address) -> i128 {
        let contributions: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&KEY_CONTRIB)
            .unwrap_or_else(|| Map::new(&env));
        contributions.get(account).unwrap_or(0)
    }

    /// Check whether `account` is whitelisted.
    pub fn is_whitelisted(env: Env, account: Address) -> bool {
        let wl: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&KEY_WHITELIST)
            .unwrap_or_else(|| Map::new(&env));
        wl.get(account).unwrap_or(false)
    }

    /// Return the current dynamic price (in payment-token units per 1 sale-token).
    pub fn current_price_view(env: Env) -> Result<i128, Error> {
        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        let state: State = env.storage().instance().get(&KEY_STATE).unwrap();
        Ok(Self::current_price(&config, state.total_raised))
    }

    // ── Internal helpers ──────────────────────────────────────────────────────

    fn open_refund_pool(
        env: &Env,
        refundable: i128,
        total_at_close: i128,
        claim_deadline_ledger: u32,
    ) {
        let pool = RefundPool {
            refundable,
            total_at_close,
            claim_deadline_ledger,
            claimed_total: 0,
            swept: false,
        };
        env.storage().instance().set(&KEY_REFUND_POOL, &pool);
        env.events().publish(
            (symbol_short!("rpool"),),
            (refundable, total_at_close, claim_deadline_ledger),
        );
    }

    /// `contribution * refundable / total_at_close`, rounded down. Depends only
    /// on the snapshot, so it is the same whatever order contributors claim in,
    /// and the shares can never add up to more than `refundable`.
    fn share_of(env: &Env, pool: &RefundPool, account: &Address) -> Result<i128, Error> {
        let contributions: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&KEY_CONTRIB)
            .unwrap_or_else(|| Map::new(env));
        let contribution = contributions.get(account.clone()).unwrap_or(0);
        if contribution <= 0 || pool.total_at_close <= 0 {
            return Ok(0);
        }
        contribution
            .checked_mul(pool.refundable)
            .ok_or(Error::Overflow)?
            .checked_div(pool.total_at_close)
            .ok_or(Error::Overflow)
    }

    fn has_claimed(env: &Env, account: &Address) -> bool {
        let claimed: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&KEY_CLAIMED)
            .unwrap_or_else(|| Map::new(env));
        claimed.get(account.clone()).unwrap_or(false)
    }

    fn claim(env: &Env, contributor: &Address) -> Result<i128, Error> {
        let config: Config = env
            .storage()
            .instance()
            .get(&KEY_CONFIG)
            .ok_or(Error::NotInitialized)?;
        let mut pool: RefundPool = env
            .storage()
            .instance()
            .get(&KEY_REFUND_POOL)
            .ok_or(Error::NothingToRefund)?;
        if pool.swept || env.ledger().sequence() > pool.claim_deadline_ledger {
            return Err(Error::ClaimWindowClosed);
        }
        if Self::has_claimed(env, contributor) {
            return Err(Error::NothingToRefund);
        }
        let amount = Self::share_of(env, &pool, contributor)?;
        if amount <= 0 {
            return Err(Error::NothingToRefund);
        }

        // Effects before the transfer (checks-effects-interactions). If the
        // transfer reverts, the whole call reverts with it and only this
        // contributor is affected.
        let mut claimed: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&KEY_CLAIMED)
            .unwrap_or_else(|| Map::new(env));
        claimed.set(contributor.clone(), true);
        env.storage().instance().set(&KEY_CLAIMED, &claimed);
        pool.claimed_total = pool.claimed_total.checked_add(amount).ok_or(Error::Overflow)?;
        env.storage().instance().set(&KEY_REFUND_POOL, &pool);

        token::Client::new(env, &config.payment_token).transfer(
            &env.current_contract_address(),
            contributor,
            &amount,
        );
        env.events()
            .publish((symbol_short!("refund"),), (contributor.clone(), amount));
        Ok(amount)
    }

    fn treasury_of(env: &Env, config: &Config) -> Address {
        env.storage()
            .instance()
            .get(&KEY_TREASURY)
            .unwrap_or_else(|| config.admin.clone())
    }

    /// Compute the current price using the linear bonding curve.
    ///
    /// `price = base_price + (total_raised / price_step) * price_increment`
    fn current_price(config: &Config, total_raised: i128) -> i128 {
        let steps = total_raised / config.price_step.max(1);
        config.base_price + steps * config.price_increment
    }
}
