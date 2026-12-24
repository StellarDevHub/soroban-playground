#![no_std]
use soroban_sdk::{
    contract, contractclient, contracterror, contractimpl, contracttype, symbol_short,
    xdr::ToXdr, Address, BytesN, Env, String, Vec,
};

const INSTANCE_BUMP_THRESHOLD: u32 = 17_280;
const INSTANCE_EXTEND_TO: u32 = 518_400;
const PERSISTENT_BUMP_THRESHOLD: u32 = 17_280;
const PERSISTENT_EXTEND_TO: u32 = 518_400;

/// Fixed-point scale of oracle prices (value units per asset unit).
pub const PRICE_SCALE: i128 = 10_000_000;
const BPS: i128 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum IndexTokenError {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    Unauthorized = 3,
    InvalidParameters = 4,
    PoolNotFound = 5,
    AssetNotFound = 6,
    InvalidWeight = 7,
    RebalanceAlreadyActive = 8,
    NoRebalancePending = 9,
    SlippageExceeded = 10,
    InsufficientBalance = 11,
    AssetAlreadyExists = 12,
    InvalidTargetWeight = 13,
    ExecutionNotConfigured = 14,
    NoVenue = 15,
    InvalidPrice = 16,
}

// ─── Sandwich-resistant rebalance execution ─────────────────────────────────
//
// A rebalance is split into legs (sell an overweight component, buy an
// underweight one). Each call to `execute_rebalance` runs one tranche of at
// most `tranche_bps` of weight, at most once per ledger, so a large rebalance
// spreads across ledgers. The order of legs is shuffled with the ledger PRNG
// when the rebalance is proposed and committed on-chain (its hash is
// published), so searchers cannot pre-position on a known sequence.
//
// Every tranche is priced off the oracle TWAP, not venue spot: the minimum
// acceptable output is the TWAP-implied amount less the slippage bound. The
// tranche is routed to the venue quoting the most output, and if even that
// breaches the bound the leg is aborted and retried next ledger. An execution
// report (target vs achieved) is stored and emitted for every tranche.

/// TWAP price source for index components.
#[contractclient(name = "PriceOracleClient")]
pub trait PriceOracle {
    /// TWAP of `asset` in value units per asset unit, scaled by PRICE_SCALE.
    fn twap(env: Env, asset: Address) -> i128;
}

/// A liquidity venue (DEX or aggregator) the rebalance can route through.
#[contractclient(name = "SwapVenueClient")]
pub trait SwapVenue {
    fn quote(env: Env, sell: Address, buy: Address, amount_in: i128) -> i128;
    fn swap(env: Env, sell: Address, buy: Address, amount_in: i128, min_out: i128) -> i128;
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionConfig {
    pub oracle: Address,
    pub venues: Vec<Address>,
    /// Ceiling on per-tranche slippage against the TWAP, in basis points.
    pub max_slippage_bps: u32,
    /// Most weight one tranche may move, in basis points.
    pub tranche_bps: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebalanceLeg {
    pub from_asset: u32,
    pub to_asset: u32,
    pub remaining_bps: u32,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RebalanceStatus {
    /// All legs are done.
    Completed,
    /// One tranche ran; more remain.
    TrancheExecuted,
    /// The best quote breached the slippage bound; retry next ledger.
    LegAborted,
    /// A tranche already ran (or aborted) this ledger.
    Waiting,
}

/// Execution quality of one tranche, for holders to audit leakage.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionReport {
    pub from_asset: u32,
    pub to_asset: u32,
    pub venue: Address,
    pub amount_in: i128,
    /// Output implied by the oracle TWAP.
    pub target_out: i128,
    /// Minimum output enforced on the venue.
    pub min_out: i128,
    pub achieved_out: i128,
    /// (target - achieved) / target, in basis points (negative = better than TWAP).
    pub slippage_bps: i128,
    pub ledger: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Asset {
    pub address: Address,
    pub symbol: String,
    pub current_weight_bps: u32,
    pub target_weight_bps: u32,
    pub balance: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexPool {
    pub id: u32,
    pub name: String,
    pub admin: Address,
    pub total_supply: i128,
    pub asset_count: u32,
    pub rebalance_threshold_bps: u32,
    pub last_rebalance: u64,
    pub active: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebalanceProposal {
    pub pool_id: u32,
    pub proposed_at: u64,
    pub executed: bool,
    /// Legs in their committed (shuffled) execution order. Empty for the
    /// initial allocation, which needs no trades.
    pub legs: Vec<RebalanceLeg>,
    /// SHA-256 of the committed leg order.
    pub order_commitment: BytesN<32>,
    pub next_leg: u32,
    /// No tranche may run before this ledger.
    pub next_ledger: u32,
}

#[contracttype]
pub enum DataKey {
    Admin,
    PoolCount,
    Pool(u32),
    Asset(u32, u32),
    AssetCount(u32),
    RebalanceProposal(u32),
    TotalValueLocked(u32),
    ShareBalance(u32, Address),
    ExecutionConfig(u32),
    LastExecution(u32),
}

#[contract]
pub struct IndexTokenContract;

#[contractimpl]
impl IndexTokenContract {
    pub fn initialize(env: Env, admin: Address) -> Result<(), IndexTokenError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(IndexTokenError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::PoolCount, &0u32);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_BUMP_THRESHOLD, INSTANCE_EXTEND_TO);
        Ok(())
    }

    pub fn create_pool(
        env: Env,
        name: String,
        rebalance_threshold_bps: u32,
    ) -> Result<u32, IndexTokenError> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(IndexTokenError::NotInitialized)?;
        admin.require_auth();

        if rebalance_threshold_bps == 0 || rebalance_threshold_bps > 5000 {
            return Err(IndexTokenError::InvalidParameters);
        }

        let pool_count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::PoolCount)
            .unwrap_or(0);
        let pool_id = pool_count + 1;

        let pool = IndexPool {
            id: pool_id,
            name,
            admin,
            total_supply: 0,
            asset_count: 0,
            rebalance_threshold_bps,
            last_rebalance: env.ledger().timestamp(),
            active: true,
        };

        env.storage().instance().set(&DataKey::Pool(pool_id), &pool);
        env.storage().instance().set(&DataKey::PoolCount, &pool_id);
        env.storage()
            .instance()
            .set(&DataKey::AssetCount(pool_id), &0u32);
        env.storage()
            .instance()
            .set(&DataKey::TotalValueLocked(pool_id), &0i128);

        env.events()
            .publish((symbol_short!("idx"), symbol_short!("pool")), pool_id);
        Ok(pool_id)
    }

    pub fn add_asset(
        env: Env,
        pool_id: u32,
        asset_address: Address,
        symbol: String,
        target_weight_bps: u32,
    ) -> Result<u32, IndexTokenError> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(IndexTokenError::NotInitialized)?;
        admin.require_auth();

        if target_weight_bps == 0 || target_weight_bps > 10000 {
            return Err(IndexTokenError::InvalidWeight);
        }

        let mut pool: IndexPool = env
            .storage()
            .instance()
            .get(&DataKey::Pool(pool_id))
            .ok_or(IndexTokenError::PoolNotFound)?;

        if !pool.active {
            return Err(IndexTokenError::InvalidParameters);
        }

        let asset_count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::AssetCount(pool_id))
            .unwrap_or(0);

        let asset = Asset {
            address: asset_address,
            symbol,
            current_weight_bps: 0,
            target_weight_bps,
            balance: 0,
        };

        let asset_id = asset_count + 1;
        env.storage()
            .persistent()
            .set(&DataKey::Asset(pool_id, asset_id), &asset);
        env.storage().persistent().extend_ttl(
            &DataKey::Asset(pool_id, asset_id),
            PERSISTENT_BUMP_THRESHOLD,
            PERSISTENT_EXTEND_TO,
        );
        env.storage()
            .instance()
            .set(&DataKey::AssetCount(pool_id), &asset_id);

        pool.asset_count = asset_id;
        env.storage().instance().set(&DataKey::Pool(pool_id), &pool);

        env.events()
            .publish((symbol_short!("idx"), symbol_short!("asset")), pool_id);
        Ok(asset_id)
    }

    pub fn deposit(
        env: Env,
        pool_id: u32,
        depositor: Address,
        amount: i128,
    ) -> Result<i128, IndexTokenError> {
        depositor.require_auth();

        if amount <= 0 {
            return Err(IndexTokenError::InvalidParameters);
        }

        let mut pool: IndexPool = env
            .storage()
            .instance()
            .get(&DataKey::Pool(pool_id))
            .ok_or(IndexTokenError::PoolNotFound)?;

        let tvl: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalValueLocked(pool_id))
            .unwrap_or(0);

        let shares = if pool.total_supply == 0 {
            amount
        } else {
            (amount * pool.total_supply) / tvl
        };

        pool.total_supply += shares;
        env.storage().instance().set(&DataKey::Pool(pool_id), &pool);

        let current: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::ShareBalance(pool_id, depositor.clone()))
            .unwrap_or(0);
        env.storage().persistent().set(
            &DataKey::ShareBalance(pool_id, depositor.clone()),
            &(current + shares),
        );

        let new_tvl = tvl + amount;
        env.storage()
            .instance()
            .set(&DataKey::TotalValueLocked(pool_id), &new_tvl);

        env.events().publish(
            (symbol_short!("idx"), symbol_short!("deposit")),
            (pool_id, depositor, amount, shares),
        );

        Ok(shares)
    }

    pub fn withdraw(
        env: Env,
        pool_id: u32,
        investor: Address,
        shares: i128,
    ) -> Result<i128, IndexTokenError> {
        investor.require_auth();

        if shares <= 0 {
            return Err(IndexTokenError::InvalidParameters);
        }

        let current: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::ShareBalance(pool_id, investor.clone()))
            .unwrap_or(0);

        if current < shares {
            return Err(IndexTokenError::InsufficientBalance);
        }

        let pool: IndexPool = env
            .storage()
            .instance()
            .get(&DataKey::Pool(pool_id))
            .ok_or(IndexTokenError::PoolNotFound)?;

        let tvl: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalValueLocked(pool_id))
            .unwrap_or(0);

        let amount = (shares * tvl) / pool.total_supply;

        env.storage().persistent().set(
            &DataKey::ShareBalance(pool_id, investor.clone()),
            &(current - shares),
        );

        let mut pool = pool;
        pool.total_supply -= shares;
        env.storage().instance().set(&DataKey::Pool(pool_id), &pool);

        let new_tvl = tvl - amount;
        env.storage()
            .instance()
            .set(&DataKey::TotalValueLocked(pool_id), &new_tvl);

        env.events().publish(
            (symbol_short!("idx"), symbol_short!("withdraw")),
            (pool_id, investor, amount, shares),
        );

        Ok(amount)
    }

    pub fn propose_rebalance(env: Env, pool_id: u32) -> Result<(), IndexTokenError> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(IndexTokenError::NotInitialized)?;
        admin.require_auth();

        if let Some(existing) = env
            .storage()
            .instance()
            .get::<DataKey, RebalanceProposal>(&DataKey::RebalanceProposal(pool_id))
        {
            if !existing.executed {
                return Err(IndexTokenError::RebalanceAlreadyActive);
            }
        }

        let pool: IndexPool = env
            .storage()
            .instance()
            .get(&DataKey::Pool(pool_id))
            .ok_or(IndexTokenError::PoolNotFound)?;

        let legs = Self::plan_legs(&env, pool_id, pool.asset_count)?;
        let order_commitment: BytesN<32> = env.crypto().sha256(&legs.clone().to_xdr(&env)).into();

        let proposal = RebalanceProposal {
            pool_id,
            proposed_at: env.ledger().timestamp(),
            executed: false,
            legs,
            order_commitment: order_commitment.clone(),
            next_leg: 0,
            next_ledger: env.ledger().sequence(),
        };
        env.storage()
            .instance()
            .set(&DataKey::RebalanceProposal(pool_id), &proposal);

        env.events().publish(
            (symbol_short!("idx"), symbol_short!("rebal")),
            (pool_id, order_commitment),
        );
        Ok(())
    }

    /// Set how rebalance tranches are priced, bounded and routed.
    pub fn set_execution_config(
        env: Env,
        pool_id: u32,
        config: ExecutionConfig,
    ) -> Result<(), IndexTokenError> {
        Self::require_admin(&env)?;
        if !env.storage().instance().has(&DataKey::Pool(pool_id)) {
            return Err(IndexTokenError::PoolNotFound);
        }
        if config.venues.is_empty() {
            return Err(IndexTokenError::NoVenue);
        }
        if config.max_slippage_bps == 0
            || config.max_slippage_bps > 1_000
            || config.tranche_bps == 0
            || config.tranche_bps > 10_000
        {
            return Err(IndexTokenError::InvalidParameters);
        }
        env.storage()
            .instance()
            .set(&DataKey::ExecutionConfig(pool_id), &config);
        Ok(())
    }

    /// Change a component's target weight (takes effect at the next proposal).
    pub fn set_target_weight(
        env: Env,
        pool_id: u32,
        asset_id: u32,
        target_weight_bps: u32,
    ) -> Result<(), IndexTokenError> {
        Self::require_admin(&env)?;
        if target_weight_bps > 10_000 {
            return Err(IndexTokenError::InvalidWeight);
        }
        let key = DataKey::Asset(pool_id, asset_id);
        let mut asset: Asset = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(IndexTokenError::AssetNotFound)?;
        asset.target_weight_bps = target_weight_bps;
        env.storage().persistent().set(&key, &asset);
        Ok(())
    }

    pub fn get_rebalance(env: Env, pool_id: u32) -> Result<RebalanceProposal, IndexTokenError> {
        env.storage()
            .instance()
            .get(&DataKey::RebalanceProposal(pool_id))
            .ok_or(IndexTokenError::NoRebalancePending)
    }

    pub fn get_last_execution(env: Env, pool_id: u32) -> Option<ExecutionReport> {
        env.storage().instance().get(&DataKey::LastExecution(pool_id))
    }

    /// Execute the next step of the pending rebalance.
    ///
    /// The initial allocation (no trades) completes at once. Otherwise one
    /// tranche runs, bounded by `min(max_slippage_bps, config ceiling)`.
    pub fn execute_rebalance(
        env: Env,
        pool_id: u32,
        max_slippage_bps: u32,
    ) -> Result<RebalanceStatus, IndexTokenError> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(IndexTokenError::NotInitialized)?;
        admin.require_auth();

        let proposal: RebalanceProposal = env
            .storage()
            .instance()
            .get(&DataKey::RebalanceProposal(pool_id))
            .ok_or(IndexTokenError::NoRebalancePending)?;

        if proposal.executed {
            return Err(IndexTokenError::RebalanceAlreadyActive);
        }

        if !proposal.legs.is_empty() {
            return Self::execute_tranche(&env, pool_id, proposal, max_slippage_bps);
        }

        let mut pool: IndexPool = env
            .storage()
            .instance()
            .get(&DataKey::Pool(pool_id))
            .ok_or(IndexTokenError::PoolNotFound)?;

        let asset_count = pool.asset_count;
        let mut total_target: u32 = 0;

        let mut i = 1;
        while i <= asset_count {
            let mut asset: Asset = env
                .storage()
                .persistent()
                .get(&DataKey::Asset(pool_id, i))
                .unwrap();
            total_target += asset.target_weight_bps;
            asset.current_weight_bps = asset.target_weight_bps;
            env.storage()
                .persistent()
                .set(&DataKey::Asset(pool_id, i), &asset);
            i += 1;
        }

        if total_target != 10000 {
            return Err(IndexTokenError::InvalidTargetWeight);
        }

        pool.last_rebalance = env.ledger().timestamp();
        env.storage().instance().set(&DataKey::Pool(pool_id), &pool);

        let mut p = proposal;
        p.executed = true;
        env.storage()
            .instance()
            .set(&DataKey::RebalanceProposal(pool_id), &p);

        env.events()
            .publish((symbol_short!("idx"), symbol_short!("rebal")), pool_id);
        Ok(RebalanceStatus::Completed)
    }

    pub fn get_pool(env: Env, pool_id: u32) -> Result<IndexPool, IndexTokenError> {
        env.storage()
            .instance()
            .get(&DataKey::Pool(pool_id))
            .ok_or(IndexTokenError::PoolNotFound)
    }

    pub fn get_asset(env: Env, pool_id: u32, asset_id: u32) -> Result<Asset, IndexTokenError> {
        env.storage()
            .persistent()
            .get(&DataKey::Asset(pool_id, asset_id))
            .ok_or(IndexTokenError::AssetNotFound)
    }

    pub fn get_shares(env: Env, pool_id: u32, investor: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::ShareBalance(pool_id, investor))
            .unwrap_or(0)
    }

    pub fn get_tvl(env: Env, pool_id: u32) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::TotalValueLocked(pool_id))
            .unwrap_or(0)
    }
}

impl IndexTokenContract {
    fn require_admin(env: &Env) -> Result<Address, IndexTokenError> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(IndexTokenError::NotInitialized)?;
        admin.require_auth();
        Ok(admin)
    }

    fn load_asset(env: &Env, pool_id: u32, asset_id: u32) -> Result<Asset, IndexTokenError> {
        env.storage()
            .persistent()
            .get(&DataKey::Asset(pool_id, asset_id))
            .ok_or(IndexTokenError::AssetNotFound)
    }

    /// Match overweight components to underweight ones, then shuffle the legs
    /// with the ledger PRNG. Returns no legs for the initial allocation.
    fn plan_legs(env: &Env, pool_id: u32, asset_count: u32) -> Result<Vec<RebalanceLeg>, IndexTokenError> {
        let mut over: Vec<(u32, u32)> = Vec::new(env);
        let mut under: Vec<(u32, u32)> = Vec::new(env);
        let mut total_target: u32 = 0;
        let mut total_current: u32 = 0;
        for id in 1..=asset_count {
            let asset = Self::load_asset(env, pool_id, id)?;
            total_target += asset.target_weight_bps;
            total_current += asset.current_weight_bps;
            if asset.current_weight_bps > asset.target_weight_bps {
                over.push_back((id, asset.current_weight_bps - asset.target_weight_bps));
            } else if asset.target_weight_bps > asset.current_weight_bps {
                under.push_back((id, asset.target_weight_bps - asset.current_weight_bps));
            }
        }
        if total_target != 10_000 {
            return Err(IndexTokenError::InvalidTargetWeight);
        }

        let mut legs: Vec<RebalanceLeg> = Vec::new(env);
        if total_current == 0 {
            return Ok(legs);
        }

        let (mut i, mut j) = (0u32, 0u32);
        let (mut over_left, mut under_left) = (0u32, 0u32);
        while i < over.len() && j < under.len() {
            let (from, excess) = over.get(i).unwrap();
            let (to, deficit) = under.get(j).unwrap();
            let have = if over_left == 0 { excess } else { over_left };
            let need = if under_left == 0 { deficit } else { under_left };
            let moved = have.min(need);
            legs.push_back(RebalanceLeg { from_asset: from, to_asset: to, remaining_bps: moved });
            over_left = have - moved;
            under_left = need - moved;
            if over_left == 0 {
                i += 1;
            }
            if under_left == 0 {
                j += 1;
            }
        }

        // Fisher-Yates shuffle with the ledger PRNG.
        let n = legs.len();
        if n > 1 {
            let mut k = n - 1;
            while k > 0 {
                let r = env.prng().gen_range::<u64>(0..=u64::from(k)) as u32;
                let a = legs.get(k).unwrap();
                let b = legs.get(r).unwrap();
                legs.set(k, b);
                legs.set(r, a);
                k -= 1;
            }
        }
        Ok(legs)
    }

    fn execute_tranche(
        env: &Env,
        pool_id: u32,
        mut proposal: RebalanceProposal,
        max_slippage_bps: u32,
    ) -> Result<RebalanceStatus, IndexTokenError> {
        let config: ExecutionConfig = env
            .storage()
            .instance()
            .get(&DataKey::ExecutionConfig(pool_id))
            .ok_or(IndexTokenError::ExecutionNotConfigured)?;

        let now = env.ledger().sequence();
        if now < proposal.next_ledger {
            return Ok(RebalanceStatus::Waiting);
        }

        let mut leg = proposal.legs.get(proposal.next_leg).ok_or(IndexTokenError::NoRebalancePending)?;
        let tranche_bps = leg.remaining_bps.min(config.tranche_bps);
        let slippage_bps = i128::from(max_slippage_bps.min(config.max_slippage_bps));

        let mut from = Self::load_asset(env, pool_id, leg.from_asset)?;
        let mut to = Self::load_asset(env, pool_id, leg.to_asset)?;

        // Size the tranche in value terms and price it off the TWAP.
        let tvl: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalValueLocked(pool_id))
            .unwrap_or(0);
        let notional = tvl * i128::from(tranche_bps) / BPS;

        let oracle = PriceOracleClient::new(env, &config.oracle);
        let price_from = oracle.twap(&from.address);
        let price_to = oracle.twap(&to.address);
        if price_from <= 0 || price_to <= 0 {
            return Err(IndexTokenError::InvalidPrice);
        }
        let amount_in = notional * PRICE_SCALE / price_from;
        let target_out = notional * PRICE_SCALE / price_to;
        let min_out = target_out * (BPS - slippage_bps) / BPS;

        // One step per ledger, whatever the outcome.
        proposal.next_ledger = now + 1;

        let report = if amount_in > 0 {
            // Route to the venue quoting the most output.
            let mut best: Option<(Address, i128)> = None;
            for venue in config.venues.iter() {
                let quote = SwapVenueClient::new(env, &venue).quote(&from.address, &to.address, &amount_in);
                if best.as_ref().map_or(true, |(_, q)| quote > *q) {
                    best = Some((venue, quote));
                }
            }
            let (venue, quote) = best.ok_or(IndexTokenError::NoVenue)?;

            if quote < min_out {
                env.storage()
                    .instance()
                    .set(&DataKey::RebalanceProposal(pool_id), &proposal);
                env.events().publish(
                    (symbol_short!("idx"), symbol_short!("abort")),
                    (pool_id, leg.from_asset, leg.to_asset, min_out, quote),
                );
                return Ok(RebalanceStatus::LegAborted);
            }

            let achieved_out = SwapVenueClient::new(env, &venue).swap(
                &from.address,
                &to.address,
                &amount_in,
                &min_out,
            );
            if achieved_out < min_out {
                return Err(IndexTokenError::SlippageExceeded);
            }
            from.balance -= amount_in;
            to.balance += achieved_out;
            Some(ExecutionReport {
                from_asset: leg.from_asset,
                to_asset: leg.to_asset,
                venue,
                amount_in,
                target_out,
                min_out,
                achieved_out,
                slippage_bps: if target_out > 0 { (target_out - achieved_out) * BPS / target_out } else { 0 },
                ledger: now,
            })
        } else {
            None
        };

        from.current_weight_bps -= tranche_bps;
        to.current_weight_bps += tranche_bps;
        env.storage().persistent().set(&DataKey::Asset(pool_id, leg.from_asset), &from);
        env.storage().persistent().set(&DataKey::Asset(pool_id, leg.to_asset), &to);

        if let Some(report) = report {
            env.events().publish(
                (symbol_short!("idx"), symbol_short!("exec")),
                (pool_id, report.clone()),
            );
            env.storage().instance().set(&DataKey::LastExecution(pool_id), &report);
        }

        leg.remaining_bps -= tranche_bps;
        proposal.legs.set(proposal.next_leg, leg.clone());
        if leg.remaining_bps == 0 {
            proposal.next_leg += 1;
        }

        let status = if proposal.next_leg >= proposal.legs.len() {
            proposal.executed = true;
            let mut pool: IndexPool = env
                .storage()
                .instance()
                .get(&DataKey::Pool(pool_id))
                .ok_or(IndexTokenError::PoolNotFound)?;
            pool.last_rebalance = env.ledger().timestamp();
            env.storage().instance().set(&DataKey::Pool(pool_id), &pool);
            RebalanceStatus::Completed
        } else {
            RebalanceStatus::TrancheExecuted
        };
        env.storage()
            .instance()
            .set(&DataKey::RebalanceProposal(pool_id), &proposal);
        Ok(status)
    }
}

mod test;
#[cfg(test)]
mod rebalance_test;
