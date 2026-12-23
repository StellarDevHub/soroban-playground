// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

#![no_std]

//! Milestone escrow with partial releases and anchored evidence (CONTRACT-223).
//!
//! ## Exact release accounting
//!
//! Each milestone tracks the amount and the basis points released so far.
//! A partial release of `bps` pays
//! `floor(amount * released_bps_after / 10_000) - released_so_far`, i.e. the
//! cumulative target is rounded **down** and each tranche pays the difference.
//! Rounding therefore never accumulates: when the cumulative total reaches
//! 10,000 bps the final tranche pays exactly `amount - released_so_far`, so
//! `sum(releases) == amount` for every milestone. Full releases, timeout
//! releases and arbitration awards always settle the unreleased remainder.
//! Release events carry the rounding rule (`floor`).
//!
//! ## Evidence anchoring
//!
//! The buyer or provider anchors a 32-byte content hash (for example the
//! SHA-256 digest behind an IPFS CID) per milestone with `submit_evidence`.
//! Anchored hashes are append-only: a submission can never be replaced, so an
//! arbitrator can detect a substituted document by recomputing its hash and
//! calling `verify_evidence`.

use soroban_sdk::{
    contract, contracterror, contractimpl, symbol_short, token, Address, BytesN, Env, Symbol, Vec,
};

/// 100% in basis points.
pub const BPS_DENOMINATOR: u32 = 10_000;
/// Most evidence hashes one milestone may anchor.
pub const MAX_EVIDENCE: u32 = 32;

#[contracterror]
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    InvalidAmount = 3,
    InvalidMilestone = 4,
    InsufficientFunds = 5,
    MilestoneNotReady = 6,
    MilestoneAlreadyApproved = 7,
    MilestoneAlreadyDisputed = 8,
    UnauthorizedDispute = 9,
    InvalidAward = 10,
    ArithmeticOverflow = 11,
    TimeoutNotReached = 12,
    ProjectNotFound = 13,
    InvalidApprover = 14,
    /// The milestone was not funded yet, or was already funded.
    NotFunded = 15,
    AlreadyFunded = 16,
    /// A milestone with this id already exists.
    MilestoneExists = 17,
    /// The milestone's funds were already fully released.
    AlreadyReleased = 18,
    /// Release bps are zero or would exceed 10,000 in total.
    InvalidBps = 19,
    /// The milestone is under dispute; only the arbitrator can settle it.
    Disputed = 20,
    /// The milestone already holds `MAX_EVIDENCE` hashes.
    TooMuchEvidence = 21,
}

#[contract]
pub struct EscrowMilestone;

#[contractimpl]
impl EscrowMilestone {
    /// Initialize the escrow contract
    pub fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        if storage_get_initialized(&env) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();

        storage_set_initialized(&env, true);
        storage_set_admin(&env, &admin);
        storage_set_project_count(&env, 0);

        env.events().publish((symbol_short!("init"),), admin);
        Ok(())
    }

    /// Create new escrow project with milestones
    pub fn create_project(
        env: Env,
        buyer: Address,
        provider: Address,
        arbitrator: Address,
        collateral_token: Address,
    ) -> Result<u64, Error> {
        ensure_initialized(&env)?;
        buyer.require_auth();

        let project_id = storage_get_project_count(&env);
        storage_set_project_count(
            &env,
            project_id.checked_add(1).ok_or(Error::ArithmeticOverflow)?,
        );

        storage_set_project(
            &env,
            project_id,
            &buyer,
            &provider,
            &arbitrator,
            &collateral_token,
        );

        env.events()
            .publish((symbol_short!("proj"),), (project_id, buyer, provider));

        Ok(project_id)
    }

    /// Add a milestone to a project. `description_hash` anchors the agreed
    /// scope document (32-byte content hash). Milestone ids cannot be reused.
    pub fn add_milestone(
        env: Env,
        project_id: u64,
        milestone_id: u32,
        description_hash: BytesN<32>,
        funding_amount: i128,
        deadline: u64,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        let (buyer, _, _, _) = storage_get_project(&env, project_id)?;
        buyer.require_auth();

        if funding_amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if deadline <= env.ledger().timestamp() {
            return Err(Error::InvalidMilestone);
        }
        if storage_get_milestone(&env, project_id, milestone_id).is_ok() {
            return Err(Error::MilestoneExists);
        }

        storage_set_milestone(&env, project_id, milestone_id, funding_amount, deadline);
        env.storage().persistent().set(
            &(symbol_short!("mdsc"), project_id, milestone_id),
            &description_hash,
        );

        env.events().publish(
            (symbol_short!("msto"),),
            (project_id, milestone_id, deadline, description_hash),
        );

        Ok(())
    }

    /// Deposit funds for milestone
    pub fn deposit_milestone(
        env: Env,
        buyer: Address,
        project_id: u64,
        milestone_id: u32,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        buyer.require_auth();

        let (proj_buyer, _, _, token_addr) = storage_get_project(&env, project_id)?;
        if proj_buyer != buyer {
            return Err(Error::InvalidApprover);
        }

        let (amount, deadline) = storage_get_milestone(&env, project_id, milestone_id)?;
        if env.ledger().timestamp() >= deadline {
            return Err(Error::MilestoneNotReady);
        }
        if storage_is_milestone_funded(&env, project_id, milestone_id) {
            return Err(Error::AlreadyFunded);
        }

        let token_client = token::Client::new(&env, &token_addr);
        token_client.transfer(&buyer, &env.current_contract_address(), &amount);

        storage_set_milestone_funded(&env, project_id, milestone_id, true);
        storage_add_project_balance(&env, project_id, amount)?;

        env.events()
            .publish((symbol_short!("dep"),), (project_id, milestone_id, amount));

        Ok(())
    }

    /// Approve milestone completion (buyer sign-off)
    pub fn approve_milestone(
        env: Env,
        buyer: Address,
        project_id: u64,
        milestone_id: u32,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        buyer.require_auth();

        let (proj_buyer, _, _, _) = storage_get_project(&env, project_id)?;
        if proj_buyer != buyer {
            return Err(Error::InvalidApprover);
        }
        if storage_is_milestone_approved(&env, project_id, milestone_id) {
            return Err(Error::MilestoneAlreadyApproved);
        }

        storage_set_milestone_approved(&env, project_id, milestone_id, true);

        env.events()
            .publish((symbol_short!("appr"),), (project_id, milestone_id));

        Ok(())
    }

    /// Buyer releases a further `bps` (basis points of the milestone amount)
    /// to the provider before full approval. The cumulative target is rounded
    /// down and the tranche pays the difference, so once 10,000 bps have been
    /// released the provider has received exactly the milestone amount.
    /// Returns the amount paid by this tranche.
    pub fn release_partial(
        env: Env,
        buyer: Address,
        project_id: u64,
        milestone_id: u32,
        bps: u32,
    ) -> Result<i128, Error> {
        ensure_initialized(&env)?;
        buyer.require_auth();

        let (proj_buyer, provider, _, token_addr) = storage_get_project(&env, project_id)?;
        if proj_buyer != buyer {
            return Err(Error::InvalidApprover);
        }
        let (amount, _) = storage_get_milestone(&env, project_id, milestone_id)?;
        ensure_releasable(&env, project_id, milestone_id)?;

        let (released, released_bps) = storage_get_released(&env, project_id, milestone_id);
        let target_bps = released_bps
            .checked_add(bps)
            .ok_or(Error::ArithmeticOverflow)?;
        if bps == 0 || target_bps > BPS_DENOMINATOR {
            return Err(Error::InvalidBps);
        }
        let payout = cumulative_floor(amount, target_bps)?
            .checked_sub(released)
            .ok_or(Error::ArithmeticOverflow)?;

        pay(&env, &token_addr, project_id, &provider, payout)?;
        let released_after = released
            .checked_add(payout)
            .ok_or(Error::ArithmeticOverflow)?;
        storage_set_released(&env, project_id, milestone_id, released_after, target_bps);
        if target_bps == BPS_DENOMINATOR {
            storage_set_milestone_released(&env, project_id, milestone_id, true);
        }

        env.events().publish(
            (symbol_short!("part"), project_id, milestone_id),
            (
                payout,
                released_after,
                target_bps,
                amount - released_after,
                Symbol::new(&env, "floor"),
            ),
        );
        Ok(payout)
    }

    /// Release the milestone's unreleased remainder to the provider after
    /// buyer approval.
    pub fn release_milestone(env: Env, project_id: u64, milestone_id: u32) -> Result<(), Error> {
        ensure_initialized(&env)?;

        let (_, provider, _, token_addr) = storage_get_project(&env, project_id)?;
        if !storage_is_milestone_approved(&env, project_id, milestone_id) {
            return Err(Error::MilestoneNotReady);
        }
        ensure_releasable(&env, project_id, milestone_id)?;

        let paid = release_remainder(&env, &token_addr, project_id, milestone_id, &provider)?;

        env.events()
            .publish((symbol_short!("rele"),), (project_id, milestone_id, paid));

        Ok(())
    }

    /// Release the unreleased remainder after the deadline if the buyer never
    /// approved (and did not dispute).
    pub fn release_after_timeout(
        env: Env,
        project_id: u64,
        milestone_id: u32,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;

        let (_, provider, _, token_addr) = storage_get_project(&env, project_id)?;
        let (_, deadline) = storage_get_milestone(&env, project_id, milestone_id)?;
        if env.ledger().timestamp() < deadline {
            return Err(Error::TimeoutNotReached);
        }
        ensure_releasable(&env, project_id, milestone_id)?;

        let paid = release_remainder(&env, &token_addr, project_id, milestone_id, &provider)?;

        env.events()
            .publish((symbol_short!("tout"),), (project_id, milestone_id, paid));

        Ok(())
    }

    /// Anchor a 32-byte evidence hash for a milestone. Either the buyer or the
    /// provider may submit; hashes are append-only and never replaced.
    /// Returns the evidence index.
    pub fn submit_evidence(
        env: Env,
        submitter: Address,
        project_id: u64,
        milestone_id: u32,
        evidence_hash: BytesN<32>,
    ) -> Result<u32, Error> {
        ensure_initialized(&env)?;
        submitter.require_auth();
        let (buyer, provider, _, _) = storage_get_project(&env, project_id)?;
        if submitter != buyer && submitter != provider {
            return Err(Error::InvalidApprover);
        }
        storage_get_milestone(&env, project_id, milestone_id)?;

        let key = (symbol_short!("evid"), project_id, milestone_id);
        let mut list: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        if list.len() >= MAX_EVIDENCE {
            return Err(Error::TooMuchEvidence);
        }
        let index = list.len();
        list.push_back(evidence_hash.clone());
        env.storage().persistent().set(&key, &list);

        env.events().publish(
            (symbol_short!("evid"), project_id, milestone_id),
            (index, evidence_hash, submitter),
        );
        Ok(index)
    }

    /// Every evidence hash anchored for the milestone, in submission order.
    pub fn evidence(env: Env, project_id: u64, milestone_id: u32) -> Vec<BytesN<32>> {
        env.storage()
            .persistent()
            .get(&(symbol_short!("evid"), project_id, milestone_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// True only if `hash` is exactly the evidence anchored at `index`; a
    /// substituted document hashes differently and returns false.
    pub fn verify_evidence(
        env: Env,
        project_id: u64,
        milestone_id: u32,
        index: u32,
        hash: BytesN<32>,
    ) -> bool {
        Self::evidence(env, project_id, milestone_id)
            .get(index)
            .map(|anchored| anchored == hash)
            .unwrap_or(false)
    }

    /// The scope document hash recorded by `add_milestone`.
    pub fn description_hash(env: Env, project_id: u64, milestone_id: u32) -> Option<BytesN<32>> {
        env.storage()
            .persistent()
            .get(&(symbol_short!("mdsc"), project_id, milestone_id))
    }

    /// `(released_amount, released_bps)` for the milestone.
    pub fn released(env: Env, project_id: u64, milestone_id: u32) -> (i128, u32) {
        storage_get_released(&env, project_id, milestone_id)
    }

    /// Declare dispute on milestone
    pub fn declare_dispute(
        env: Env,
        disputer: Address,
        project_id: u64,
        milestone_id: u32,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;
        disputer.require_auth();

        let (buyer, _, _, _) = storage_get_project(&env, project_id)?;
        if disputer != buyer {
            return Err(Error::UnauthorizedDispute);
        }
        if storage_is_milestone_disputed(&env, project_id, milestone_id) {
            return Err(Error::MilestoneAlreadyDisputed);
        }
        if !storage_is_milestone_funded(&env, project_id, milestone_id) {
            return Err(Error::NotFunded);
        }
        if storage_is_milestone_released(&env, project_id, milestone_id) {
            return Err(Error::AlreadyReleased);
        }

        storage_set_milestone_disputed(&env, project_id, milestone_id, true);

        env.events().publish(
            (symbol_short!("disp"),),
            (project_id, milestone_id, disputer),
        );

        Ok(())
    }

    /// Arbitrator settles a disputed milestone's unreleased remainder:
    /// `buyer_bps` of it (rounded down) returns to the buyer and the provider
    /// receives the rest, so the two legs always sum to the remainder.
    pub fn award_split(
        env: Env,
        project_id: u64,
        milestone_id: u32,
        buyer_bps: u32,
    ) -> Result<(), Error> {
        ensure_initialized(&env)?;

        let (buyer, provider, arbitrator, token_addr) = storage_get_project(&env, project_id)?;
        arbitrator.require_auth();

        if !storage_is_milestone_disputed(&env, project_id, milestone_id) {
            return Err(Error::InvalidAmount);
        }
        if storage_is_milestone_resolved(&env, project_id, milestone_id)
            || storage_is_milestone_released(&env, project_id, milestone_id)
        {
            return Err(Error::AlreadyReleased);
        }
        if buyer_bps > BPS_DENOMINATOR {
            return Err(Error::InvalidAward);
        }

        let (amount, _) = storage_get_milestone(&env, project_id, milestone_id)?;
        let (released, _) = storage_get_released(&env, project_id, milestone_id);
        let remaining = amount
            .checked_sub(released)
            .ok_or(Error::ArithmeticOverflow)?;
        let buyer_amount = cumulative_floor(remaining, buyer_bps)?;
        let provider_amount = remaining
            .checked_sub(buyer_amount)
            .ok_or(Error::ArithmeticOverflow)?;

        pay(&env, &token_addr, project_id, &buyer, buyer_amount)?;
        pay(&env, &token_addr, project_id, &provider, provider_amount)?;

        storage_set_released(&env, project_id, milestone_id, amount, BPS_DENOMINATOR);
        storage_set_milestone_released(&env, project_id, milestone_id, true);
        storage_set_milestone_resolved(&env, project_id, milestone_id, true);

        env.events().publish(
            (symbol_short!("awar"),),
            (
                project_id,
                milestone_id,
                buyer_bps,
                buyer_amount,
                provider_amount,
                Symbol::new(&env, "floor"),
            ),
        );

        Ok(())
    }

    /// Mutual cancellation - return funds
    pub fn cancel_project(env: Env, project_id: u64) -> Result<(), Error> {
        ensure_initialized(&env)?;

        let (buyer, provider, _, token_addr) = storage_get_project(&env, project_id)?;
        buyer.require_auth();
        provider.require_auth();

        // Every funded but unreleased unit of the project.
        let total_balance = storage_get_project_balance(&env, project_id);

        if total_balance > 0 {
            let buyer_share = total_balance
                .checked_div(2)
                .ok_or(Error::ArithmeticOverflow)?;
            let provider_share = total_balance
                .checked_sub(buyer_share)
                .ok_or(Error::ArithmeticOverflow)?;
            pay(&env, &token_addr, project_id, &buyer, buyer_share)?;
            pay(&env, &token_addr, project_id, &provider, provider_share)?;
        }

        storage_set_project_cancelled(&env, project_id, true);

        env.events().publish((symbol_short!("canc"),), project_id);

        Ok(())
    }

    /// Get milestone status
    pub fn milestone_status(
        env: Env,
        project_id: u64,
        milestone_id: u32,
    ) -> Result<(bool, bool, bool, bool), Error> {
        let funded = storage_is_milestone_funded(&env, project_id, milestone_id);
        let approved = storage_is_milestone_approved(&env, project_id, milestone_id);
        let disputed = storage_is_milestone_disputed(&env, project_id, milestone_id);
        let released = storage_is_milestone_released(&env, project_id, milestone_id);

        Ok((funded, approved, disputed, released))
    }
}

/// `floor(amount * bps / 10_000)` with checked intermediate arithmetic.
fn cumulative_floor(amount: i128, bps: u32) -> Result<i128, Error> {
    Ok(amount
        .checked_mul(bps as i128)
        .ok_or(Error::ArithmeticOverflow)?
        / BPS_DENOMINATOR as i128)
}

/// A milestone can pay out only once funded, while not disputed (the
/// arbitrator settles disputes) and not yet fully released.
fn ensure_releasable(env: &Env, project_id: u64, milestone_id: u32) -> Result<(), Error> {
    if !storage_is_milestone_funded(env, project_id, milestone_id) {
        return Err(Error::NotFunded);
    }
    if storage_is_milestone_released(env, project_id, milestone_id) {
        return Err(Error::AlreadyReleased);
    }
    if storage_is_milestone_disputed(env, project_id, milestone_id) {
        return Err(Error::Disputed);
    }
    Ok(())
}

/// Pays the unreleased remainder to `to` and marks the milestone released.
fn release_remainder(
    env: &Env,
    token_addr: &Address,
    project_id: u64,
    milestone_id: u32,
    to: &Address,
) -> Result<i128, Error> {
    let (amount, _) = storage_get_milestone(env, project_id, milestone_id)?;
    let (released, _) = storage_get_released(env, project_id, milestone_id);
    let remaining = amount
        .checked_sub(released)
        .ok_or(Error::ArithmeticOverflow)?;
    pay(env, token_addr, project_id, to, remaining)?;
    storage_set_released(env, project_id, milestone_id, amount, BPS_DENOMINATOR);
    storage_set_milestone_released(env, project_id, milestone_id, true);
    Ok(remaining)
}

/// Transfers escrowed funds out and debits the project balance.
fn pay(
    env: &Env,
    token_addr: &Address,
    project_id: u64,
    to: &Address,
    amount: i128,
) -> Result<(), Error> {
    if amount <= 0 {
        return Ok(());
    }
    storage_add_project_balance(env, project_id, -amount)?;
    token::Client::new(env, token_addr).transfer(&env.current_contract_address(), to, &amount);
    Ok(())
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

fn storage_set_admin(env: &Env, admin: &Address) {
    env.storage()
        .persistent()
        .set(&symbol_short!("admin"), admin);
}

fn storage_get_project_count(env: &Env) -> u64 {
    env.storage()
        .persistent()
        .get(&symbol_short!("pcnt"))
        .unwrap_or(0)
}

fn storage_set_project_count(env: &Env, count: u64) {
    env.storage()
        .persistent()
        .set(&symbol_short!("pcnt"), &count);
}

fn storage_set_project(
    env: &Env,
    id: u64,
    buyer: &Address,
    provider: &Address,
    arbitrator: &Address,
    token: &Address,
) {
    let key = (symbol_short!("proj"), id);
    let value = (
        buyer.clone(),
        provider.clone(),
        arbitrator.clone(),
        token.clone(),
    );
    env.storage().persistent().set(&key, &value);
}

fn storage_get_project(env: &Env, id: u64) -> Result<(Address, Address, Address, Address), Error> {
    let key = (symbol_short!("proj"), id);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::ProjectNotFound)
}

fn storage_set_milestone(
    env: &Env,
    project_id: u64,
    milestone_id: u32,
    amount: i128,
    deadline: u64,
) {
    let key = (symbol_short!("msto"), project_id, milestone_id);
    let value = (amount, deadline);
    env.storage().persistent().set(&key, &value);
}

fn storage_get_milestone(
    env: &Env,
    project_id: u64,
    milestone_id: u32,
) -> Result<(i128, u64), Error> {
    let key = (symbol_short!("msto"), project_id, milestone_id);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::InvalidMilestone)
}

fn storage_is_milestone_funded(env: &Env, project_id: u64, milestone_id: u32) -> bool {
    let key = (symbol_short!("fund"), project_id, milestone_id);
    env.storage().persistent().get(&key).unwrap_or(false)
}

fn storage_set_milestone_funded(env: &Env, project_id: u64, milestone_id: u32, funded: bool) {
    let key = (symbol_short!("fund"), project_id, milestone_id);
    env.storage().persistent().set(&key, &funded);
}

fn storage_is_milestone_approved(env: &Env, project_id: u64, milestone_id: u32) -> bool {
    let key = (symbol_short!("appr"), project_id, milestone_id);
    env.storage().persistent().get(&key).unwrap_or(false)
}

fn storage_set_milestone_approved(env: &Env, project_id: u64, milestone_id: u32, approved: bool) {
    let key = (symbol_short!("appr"), project_id, milestone_id);
    env.storage().persistent().set(&key, &approved);
}

fn storage_is_milestone_disputed(env: &Env, project_id: u64, milestone_id: u32) -> bool {
    let key = (symbol_short!("disp"), project_id, milestone_id);
    env.storage().persistent().get(&key).unwrap_or(false)
}

fn storage_set_milestone_disputed(env: &Env, project_id: u64, milestone_id: u32, disputed: bool) {
    let key = (symbol_short!("disp"), project_id, milestone_id);
    env.storage().persistent().set(&key, &disputed);
}

fn storage_is_milestone_released(env: &Env, project_id: u64, milestone_id: u32) -> bool {
    let key = (symbol_short!("rele"), project_id, milestone_id);
    env.storage().persistent().get(&key).unwrap_or(false)
}

fn storage_set_milestone_released(env: &Env, project_id: u64, milestone_id: u32, released: bool) {
    let key = (symbol_short!("rele"), project_id, milestone_id);
    env.storage().persistent().set(&key, &released);
}

fn storage_is_milestone_resolved(env: &Env, project_id: u64, milestone_id: u32) -> bool {
    let key = (symbol_short!("res"), project_id, milestone_id);
    env.storage().persistent().get(&key).unwrap_or(false)
}

fn storage_set_milestone_resolved(env: &Env, project_id: u64, milestone_id: u32, resolved: bool) {
    let key = (symbol_short!("res"), project_id, milestone_id);
    env.storage().persistent().set(&key, &resolved);
}

fn storage_get_project_balance(env: &Env, project_id: u64) -> i128 {
    let key = (symbol_short!("bal"), project_id);
    env.storage().persistent().get(&key).unwrap_or(0)
}

fn storage_set_project_cancelled(env: &Env, project_id: u64, cancelled: bool) {
    let key = (symbol_short!("canc"), project_id);
    env.storage().persistent().set(&key, &cancelled);
}

fn storage_add_project_balance(env: &Env, project_id: u64, delta: i128) -> Result<(), Error> {
    let key = (symbol_short!("bal"), project_id);
    let next = storage_get_project_balance(env, project_id)
        .checked_add(delta)
        .ok_or(Error::ArithmeticOverflow)?;
    if next < 0 {
        return Err(Error::InsufficientFunds);
    }
    env.storage().persistent().set(&key, &next);
    Ok(())
}

fn storage_get_released(env: &Env, project_id: u64, milestone_id: u32) -> (i128, u32) {
    env.storage()
        .persistent()
        .get(&(symbol_short!("rlsd"), project_id, milestone_id))
        .unwrap_or((0, 0))
}

fn storage_set_released(env: &Env, project_id: u64, milestone_id: u32, amount: i128, bps: u32) {
    env.storage().persistent().set(
        &(symbol_short!("rlsd"), project_id, milestone_id),
        &(amount, bps),
    );
}

#[cfg(test)]
mod test;
