// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

#![no_std]

use soroban_sdk::{contract, contracterror, contractimpl, symbol_short, token, Address, Env};

const UNBONDING_PERIOD: u64 = 7 * 24 * 60 * 60; // 7 days in seconds

// ── Inflation-attack mitigation (ERC-4626 style) ────────────────────────────
//
// The classic first-depositor attack: stake 1 unit, donate a large amount so
// one share is worth a fortune, and the next depositor's mint rounds down to
// zero shares while their deposit is captured. Three defences apply here:
//
// 1. Virtual shares/assets: every conversion behaves as if VIRTUAL_SHARES
//    shares and VIRTUAL_ASSETS assets already existed, so the share price can
//    never be pushed arbitrarily high by a near-empty pool.
// 2. Dead shares: the first stake must be at least MIN_INITIAL_DEPOSIT, and
//    DEAD_SHARES of the shares it mints are locked forever, so the pool can
//    never be drained back to a dust supply.
// 3. Internal accounting: share price follows `total_pooled`, which only
//    moves on stake/unstake/rewards. Tokens sent straight to the contract are
//    ignored until `skim_surplus` folds them in, at most MAX_SKIM_BPS of the
//    pool per epoch.

/// Virtual share offset used in every share/asset conversion.
pub const VIRTUAL_SHARES: i128 = 1;
/// Virtual asset offset used in every share/asset conversion.
pub const VIRTUAL_ASSETS: i128 = 1;
/// Minimum size of the very first stake.
pub const MIN_INITIAL_DEPOSIT: i128 = 1_000_000;
/// Shares from the first stake that are locked permanently.
pub const DEAD_SHARES: i128 = 1_000;
/// Most of the pool a skim may add, in basis points, once per epoch.
pub const MAX_SKIM_BPS: i128 = 100;

// Error types
#[contracterror]
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    InvalidAmount = 3,
    InsufficientBalance = 4,
    InsufficientLiquidity = 5,
    UnbondingNotReady = 6,
    NoPosition = 7,
    ArithmeticOverflow = 8,
    InvalidValidator = 9,
    SlashProtection = 10,
    FlashLoanReentry = 11,
    InitialDepositTooSmall = 12,
    SkimAlreadyDone = 13,
}

#[contract]
pub struct LiquidStaking;

#[contractimpl]
impl LiquidStaking {
    /// Initialize the liquid staking contract
    pub fn initialize(env: Env, admin: Address, staking_token: Address) -> Result<(), Error> {
        if storage_get_initialized(&env) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();

        storage_set_initialized(&env, true);
        storage_set_admin(&env, &admin);
        storage_set_staking_token(&env, &staking_token);
        storage_set_total_pooled(&env, 0);
        storage_set_total_stoken(&env, 0);
        storage_set_epoch(&env, 0);

        env.events()
            .publish((symbol_short!("init"),), (&admin, &staking_token));
        Ok(())
    }

    /// Stake assets and receive sTokens
    pub fn stake(env: Env, staker: Address, amount: i128) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        staker.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        // Transfer staking tokens to contract
        let token_client = token::Client::new(&env, &storage_get_staking_token(&env));
        token_client.transfer(&staker, &env.current_contract_address(), &amount);

        // Calculate sTokens to mint based on exchange rate
        let total_pooled = storage_get_total_pooled(&env);
        let total_stoken = storage_get_total_stoken(&env);

        let first_stake = total_stoken == 0;
        if first_stake && amount < MIN_INITIAL_DEPOSIT {
            return Err(Error::InitialDepositTooSmall);
        }

        // sToken = amount * (total_stoken + V_s) / (total_pooled + V_a), rounded down.
        let minted = assets_to_shares(amount, total_pooled, total_stoken)?;

        // The first stake permanently locks DEAD_SHARES of what it mints.
        let stoken_amount = if first_stake {
            minted.checked_sub(DEAD_SHARES).ok_or(Error::ArithmeticOverflow)?
        } else {
            minted
        };

        if stoken_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        // Update balances
        let staker_balance = storage_get_stoken_balance(&env, &staker);
        storage_set_stoken_balance(&env, &staker, staker_balance.checked_add(stoken_amount).ok_or(Error::ArithmeticOverflow)?);
        storage_set_total_pooled(&env, total_pooled.checked_add(amount).ok_or(Error::ArithmeticOverflow)?);
        storage_set_total_stoken(&env, total_stoken.checked_add(minted).ok_or(Error::ArithmeticOverflow)?);
        if first_stake {
            storage_set_dead_shares(&env, DEAD_SHARES);
        }

        env.events()
            .publish((symbol_short!("stake"),), (&staker, amount, stoken_amount));

        Ok(stoken_amount)
    }

    /// Queue unbonding of sTokens (7-day cooldown)
    pub fn queue_unbond(env: Env, staker: Address, stoken_amount: i128) -> Result<u64, Error> {
        ensure_initialized(&env)?;
        staker.require_auth();

        if stoken_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let balance = storage_get_stoken_balance(&env, &staker);
        if balance < stoken_amount {
            return Err(Error::InsufficientBalance);
        }

        // Deduct from staker balance
        storage_set_stoken_balance(&env, &staker, balance.checked_sub(stoken_amount).ok_or(Error::ArithmeticOverflow)?);

        // Create unbonding queue entry
        let current_time = env.ledger().timestamp();
        let unlock_time = current_time.checked_add(UNBONDING_PERIOD).ok_or(Error::ArithmeticOverflow)?;

        let unbond_id = storage_get_next_unbond_id(&env);
        storage_set_next_unbond_id(&env, unbond_id.checked_add(1).ok_or(Error::ArithmeticOverflow)?);

        storage_set_unbonding(&env, unbond_id, &staker, stoken_amount, unlock_time);

        env.events()
            .publish((symbol_short!("queueu"),), (&staker, unbond_id, unlock_time));

        Ok(unbond_id)
    }

    /// Claim unbonded assets after cooldown period
    pub fn claim_unbond(env: Env, staker: Address, unbond_id: u64) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        staker.require_auth();

        let current_time = env.ledger().timestamp();

        let (unbond_staker, stoken_amount, unlock_time) = storage_get_unbonding(&env, unbond_id)?;

        if unbond_staker != staker {
            return Err(Error::NoPosition);
        }

        if current_time < unlock_time {
            return Err(Error::UnbondingNotReady);
        }

        // Calculate assets based on exchange rate
        let total_pooled = storage_get_total_pooled(&env);
        let total_stoken = storage_get_total_stoken(&env);

        if total_stoken <= 0 {
            return Err(Error::InsufficientLiquidity);
        }

        let asset_amount = shares_to_assets(stoken_amount, total_pooled, total_stoken)?;

        if asset_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        // Remove unbonding record
        storage_delete_unbonding(&env, unbond_id);

        // Update pools
        let new_total_stoken = total_stoken.checked_sub(stoken_amount).ok_or(Error::ArithmeticOverflow)?;
        let new_total_pooled = total_pooled.checked_sub(asset_amount).ok_or(Error::ArithmeticOverflow)?;

        storage_set_total_stoken(&env, new_total_stoken);
        storage_set_total_pooled(&env, new_total_pooled);

        // Transfer assets back to staker
        let token_client = token::Client::new(&env, &storage_get_staking_token(&env));
        token_client.transfer(&env.current_contract_address(), &staker, &asset_amount);

        env.events()
            .publish((symbol_short!("claim"),), (&staker, unbond_id, asset_amount));

        Ok(asset_amount)
    }

    /// Instant unstaking via swap pool (with dynamic liquidity fee)
    pub fn instant_unstake(env: Env, staker: Address, stoken_amount: i128) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        staker.require_auth();

        if stoken_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let balance = storage_get_stoken_balance(&env, &staker);
        if balance < stoken_amount {
            return Err(Error::InsufficientBalance);
        }

        // Check for flash loan reentrancy
        let flash_guard = storage_get_flash_guard(&env);
        if flash_guard > 0 {
            return Err(Error::FlashLoanReentry);
        }

        // Calculate base asset amount
        let total_pooled = storage_get_total_pooled(&env);
        let total_stoken = storage_get_total_stoken(&env);

        if total_stoken <= 0 {
            return Err(Error::InsufficientLiquidity);
        }

        let base_assets = shares_to_assets(stoken_amount, total_pooled, total_stoken)?;

        if base_assets <= 0 {
            return Err(Error::InvalidAmount);
        }

        // Apply dynamic liquidity fee (0.5% to 2% based on pool depth)
        let pool_utilization = base_assets.checked_mul(100)
            .ok_or(Error::ArithmeticOverflow)?
            .checked_div(total_pooled.checked_add(1).ok_or(Error::ArithmeticOverflow)?)
            .ok_or(Error::ArithmeticOverflow)?;

        let fee_basis = if pool_utilization > 20 { 200 } else { 50 }; // 2% or 0.5%
        let fee = base_assets.checked_mul(fee_basis)
            .ok_or(Error::ArithmeticOverflow)?
            .checked_div(10000)
            .ok_or(Error::ArithmeticOverflow)?;

        let asset_amount = base_assets.checked_sub(fee).ok_or(Error::ArithmeticOverflow)?;

        if asset_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        // Update balances
        storage_set_stoken_balance(&env, &staker, balance.checked_sub(stoken_amount).ok_or(Error::ArithmeticOverflow)?);
        let new_total_stoken = total_stoken.checked_sub(stoken_amount).ok_or(Error::ArithmeticOverflow)?;
        let new_total_pooled = total_pooled.checked_sub(asset_amount).ok_or(Error::ArithmeticOverflow)?;

        storage_set_total_stoken(&env, new_total_stoken);
        storage_set_total_pooled(&env, new_total_pooled);

        // Transfer assets back to staker
        let token_client = token::Client::new(&env, &storage_get_staking_token(&env));
        token_client.transfer(&env.current_contract_address(), &staker, &asset_amount);

        env.events()
            .publish((symbol_short!("unsta"),), (&staker, stoken_amount, asset_amount, fee));

        Ok(asset_amount)
    }

    /// Accrue epoch rewards (increases sToken exchange rate)
    pub fn accrue_epoch_rewards(env: Env, reward_amount: i128) -> Result<(), Error> {
        ensure_initialized(&env)?;
        let admin = storage_get_admin(&env);
        admin.require_auth();

        if reward_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        // Transfer reward tokens to contract
        let token_client = token::Client::new(&env, &storage_get_staking_token(&env));
        token_client.transfer(&admin, &env.current_contract_address(), &reward_amount);

        // Add to total pooled (increases sToken value)
        let total_pooled = storage_get_total_pooled(&env);
        let new_total = total_pooled.checked_add(reward_amount).ok_or(Error::ArithmeticOverflow)?;
        storage_set_total_pooled(&env, new_total);

        // Increment epoch
        let epoch = storage_get_epoch(&env);
        storage_set_epoch(&env, epoch.checked_add(1).ok_or(Error::ArithmeticOverflow)?);

        env.events()
            .publish((symbol_short!("epoch"),), (epoch, reward_amount, new_total));

        Ok(())
    }

    /// Get current exchange rate (assets per sToken)
    pub fn exchange_rate(env: Env) -> Result<i128, Error> {
        ensure_initialized(&env)?;

        let total_pooled = storage_get_total_pooled(&env);
        let total_stoken = storage_get_total_stoken(&env);

        // Rate = (total_pooled + V_a) / (total_stoken + V_s), scaled by 1e9.
        let rate = total_pooled
            .checked_add(VIRTUAL_ASSETS)
            .ok_or(Error::ArithmeticOverflow)?
            .checked_mul(1_000_000_000)
            .ok_or(Error::ArithmeticOverflow)?
            .checked_div(total_stoken.checked_add(VIRTUAL_SHARES).ok_or(Error::ArithmeticOverflow)?)
            .ok_or(Error::ArithmeticOverflow)?;

        Ok(rate)
    }

    /// Fold tokens sent straight to the contract into the pool, bounded.
    ///
    /// Direct transfers do not change `total_pooled`, so they cannot move the
    /// share price on their own. This admin call adds at most MAX_SKIM_BPS of
    /// the current pool, once per epoch; anything above that stays outside
    /// the accounting. Returns the amount added.
    pub fn skim_surplus(env: Env) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        storage_get_admin(&env).require_auth();

        let epoch = storage_get_epoch(&env);
        if storage_get_last_skim_epoch(&env) == Some(epoch) {
            return Err(Error::SkimAlreadyDone);
        }

        let total_pooled = storage_get_total_pooled(&env);
        let token_client = token::Client::new(&env, &storage_get_staking_token(&env));
        let balance = token_client.balance(&env.current_contract_address());
        let surplus = balance.checked_sub(total_pooled).ok_or(Error::ArithmeticOverflow)?;
        if surplus <= 0 {
            return Ok(0);
        }

        let cap = total_pooled
            .checked_mul(MAX_SKIM_BPS)
            .ok_or(Error::ArithmeticOverflow)?
            / 10_000;
        let skimmed = if surplus < cap { surplus } else { cap };

        storage_set_total_pooled(&env, total_pooled.checked_add(skimmed).ok_or(Error::ArithmeticOverflow)?);
        storage_set_last_skim_epoch(&env, epoch);

        env.events()
            .publish((symbol_short!("skim"),), (epoch, surplus, skimmed));

        Ok(skimmed)
    }

    /// Shares locked forever by the first stake.
    pub fn dead_shares(env: Env) -> i128 {
        storage_get_dead_shares(&env)
    }

    /// Assets currently redeemable for `shares` (before unstake fees).
    pub fn preview_redeem(env: Env, shares: i128) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        shares_to_assets(shares, storage_get_total_pooled(&env), storage_get_total_stoken(&env))
    }

    /// Get sToken balance for address
    pub fn balance_of(env: Env, account: Address) -> i128 {
        storage_get_stoken_balance(&env, &account)
    }

    /// Get total pooled assets
    pub fn total_pooled(env: Env) -> i128 {
        storage_get_total_pooled(&env)
    }

    /// Get total sToken supply
    pub fn total_stoken(env: Env) -> i128 {
        storage_get_total_stoken(&env)
    }

    /// Get current epoch
    pub fn current_epoch(env: Env) -> u64 {
        storage_get_epoch(&env)
    }
}

/// shares = assets × (total_shares + V_s) / (total_assets + V_a), rounded down.
fn assets_to_shares(assets: i128, total_assets: i128, total_shares: i128) -> Result<i128, Error> {
    assets
        .checked_mul(total_shares.checked_add(VIRTUAL_SHARES).ok_or(Error::ArithmeticOverflow)?)
        .ok_or(Error::ArithmeticOverflow)?
        .checked_div(total_assets.checked_add(VIRTUAL_ASSETS).ok_or(Error::ArithmeticOverflow)?)
        .ok_or(Error::ArithmeticOverflow)
}

/// assets = shares × (total_assets + V_a) / (total_shares + V_s), rounded down.
fn shares_to_assets(shares: i128, total_assets: i128, total_shares: i128) -> Result<i128, Error> {
    shares
        .checked_mul(total_assets.checked_add(VIRTUAL_ASSETS).ok_or(Error::ArithmeticOverflow)?)
        .ok_or(Error::ArithmeticOverflow)?
        .checked_div(total_shares.checked_add(VIRTUAL_SHARES).ok_or(Error::ArithmeticOverflow)?)
        .ok_or(Error::ArithmeticOverflow)
}

fn ensure_initialized(env: &Env) -> Result<(), Error> {
    if !storage_get_initialized(env) {
        return Err(Error::NotInitialized);
    }
    Ok(())
}

// Storage helpers
fn storage_get_initialized(env: &Env) -> bool {
    env.storage()
        .persistent()
        .get(&symbol_short!("init"))
        .unwrap_or(false)
}

fn storage_set_initialized(env: &Env, value: bool) {
    env.storage()
        .persistent()
        .set(&symbol_short!("init"), &value);
}

fn storage_get_admin(env: &Env) -> Address {
    env.storage()
        .persistent()
        .get(&symbol_short!("admin"))
        .unwrap()
}

fn storage_set_admin(env: &Env, admin: &Address) {
    env.storage()
        .persistent()
        .set(&symbol_short!("admin"), admin);
}

fn storage_get_staking_token(env: &Env) -> Address {
    env.storage()
        .persistent()
        .get(&symbol_short!("token"))
        .unwrap()
}

fn storage_set_staking_token(env: &Env, token: &Address) {
    env.storage()
        .persistent()
        .set(&symbol_short!("token"), token);
}

fn storage_get_total_pooled(env: &Env) -> i128 {
    env.storage()
        .persistent()
        .get(&symbol_short!("pool"))
        .unwrap_or(0)
}

fn storage_set_total_pooled(env: &Env, amount: i128) {
    env.storage()
        .persistent()
        .set(&symbol_short!("pool"), &amount);
}

fn storage_get_total_stoken(env: &Env) -> i128 {
    env.storage()
        .persistent()
        .get(&symbol_short!("stkn"))
        .unwrap_or(0)
}

fn storage_set_total_stoken(env: &Env, amount: i128) {
    env.storage()
        .persistent()
        .set(&symbol_short!("stkn"), &amount);
}

fn storage_get_epoch(env: &Env) -> u64 {
    env.storage()
        .persistent()
        .get(&symbol_short!("epoc"))
        .unwrap_or(0)
}

fn storage_set_epoch(env: &Env, epoch: u64) {
    env.storage()
        .persistent()
        .set(&symbol_short!("epoc"), &epoch);
}

fn storage_get_stoken_balance(env: &Env, account: &Address) -> i128 {
    let key = (symbol_short!("bal"), account);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(0)
}

fn storage_set_stoken_balance(env: &Env, account: &Address, balance: i128) {
    let key = (symbol_short!("bal"), account);
    env.storage()
        .persistent()
        .set(&key, &balance);
}

fn storage_get_next_unbond_id(env: &Env) -> u64 {
    env.storage()
        .persistent()
        .get(&symbol_short!("unbid"))
        .unwrap_or(0)
}

fn storage_set_next_unbond_id(env: &Env, id: u64) {
    env.storage()
        .persistent()
        .set(&symbol_short!("unbid"), &id);
}

fn storage_set_unbonding(env: &Env, id: u64, staker: &Address, stoken_amount: i128, unlock_time: u64) {
    let key = (symbol_short!("unbd"), id);
    let value = (staker.clone(), stoken_amount, unlock_time);
    env.storage()
        .persistent()
        .set(&key, &value);
}

fn storage_get_unbonding(env: &Env, id: u64) -> Result<(Address, i128, u64), Error> {
    let key = (symbol_short!("unbd"), id);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::NoPosition)
}

fn storage_delete_unbonding(env: &Env, id: u64) {
    let key = (symbol_short!("unbd"), id);
    env.storage()
        .persistent()
        .remove(&key);
}

fn storage_get_flash_guard(env: &Env) -> u64 {
    env.storage()
        .persistent()
        .get(&symbol_short!("flsh"))
        .unwrap_or(0)
}

fn storage_get_dead_shares(env: &Env) -> i128 {
    env.storage()
        .persistent()
        .get(&symbol_short!("dead"))
        .unwrap_or(0)
}

fn storage_set_dead_shares(env: &Env, shares: i128) {
    env.storage()
        .persistent()
        .set(&symbol_short!("dead"), &shares);
}

fn storage_get_last_skim_epoch(env: &Env) -> Option<u64> {
    env.storage()
        .persistent()
        .get(&symbol_short!("skimep"))
}

fn storage_set_last_skim_epoch(env: &Env, epoch: u64) {
    env.storage()
        .persistent()
        .set(&symbol_short!("skimep"), &epoch);
}

#[cfg(test)]
mod test;
