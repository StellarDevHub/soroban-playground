#![cfg(test)]
//! Rebalance execution: tranching, TWAP-bounded slippage, routing, committed
//! lane order and sandwich simulations.

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::xdr::ToXdr;
use soroban_sdk::{contract, contractimpl, contracttype, vec, Address, BytesN, Env, String};

// ── Mock oracle ──────────────────────────────────────────────────────────────

#[contract]
pub struct MockOracle;

#[contracttype]
enum OracleKey {
    Price(Address),
}

#[contractimpl]
impl MockOracle {
    pub fn set_price(env: Env, asset: Address, price: i128) {
        env.storage().instance().set(&OracleKey::Price(asset), &price);
    }

    pub fn twap(env: Env, asset: Address) -> i128 {
        env.storage().instance().get(&OracleKey::Price(asset)).unwrap()
    }
}

// ── Mock venue: fair price from its own spot table, minus price impact ────────

#[contract]
pub struct MockVenue;

#[contracttype]
enum VenueKey {
    Spot(Address),
    ImpactBps,
    Swaps,
}

#[contractimpl]
impl MockVenue {
    pub fn set_spot(env: Env, asset: Address, price: i128) {
        env.storage().instance().set(&VenueKey::Spot(asset), &price);
    }

    pub fn set_impact(env: Env, impact_bps: i128) {
        env.storage().instance().set(&VenueKey::ImpactBps, &impact_bps);
    }

    pub fn swaps(env: Env) -> u32 {
        env.storage().instance().get(&VenueKey::Swaps).unwrap_or(0)
    }

    pub fn quote(env: Env, sell: Address, buy: Address, amount_in: i128) -> i128 {
        let spot_sell: i128 = env.storage().instance().get(&VenueKey::Spot(sell)).unwrap();
        let spot_buy: i128 = env.storage().instance().get(&VenueKey::Spot(buy)).unwrap();
        let impact: i128 = env.storage().instance().get(&VenueKey::ImpactBps).unwrap_or(0);
        amount_in * spot_sell / spot_buy * (10_000 - impact) / 10_000
    }

    pub fn swap(env: Env, sell: Address, buy: Address, amount_in: i128, min_out: i128) -> i128 {
        let out = Self::quote(env.clone(), sell, buy, amount_in);
        assert!(out >= min_out, "venue: below min_out");
        let n = Self::swaps(env.clone()) + 1;
        env.storage().instance().set(&VenueKey::Swaps, &n);
        out
    }
}

// ── Fixture ──────────────────────────────────────────────────────────────────

struct Fx {
    env: Env,
    index: IndexTokenContractClient<'static>,
    oracle: MockOracleClient<'static>,
    pool: u32,
    assets: [Address; 3],
}

const PRICE: i128 = PRICE_SCALE; // every component worth 1.0 at the TWAP

fn venue(env: &Env, assets: &[Address; 3], impact_bps: i128) -> MockVenueClient<'static> {
    let v = MockVenueClient::new(env, &env.register(MockVenue, ()));
    for a in assets.iter() {
        v.set_spot(a, &PRICE);
    }
    v.set_impact(&impact_bps);
    v
}

/// Three components at 4000/3000/3000, allocated, 1,000,000 TVL.
fn setup() -> Fx {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let index = IndexTokenContractClient::new(&env, &env.register(IndexTokenContract, ()));
    index.initialize(&admin);
    let pool = index.create_pool(&String::from_str(&env, "Index"), &500);

    let assets = [Address::generate(&env), Address::generate(&env), Address::generate(&env)];
    for (asset, (sym, weight)) in assets.iter().zip([("A", 4000), ("B", 3000), ("C", 3000)]) {
        index.add_asset(&pool, asset, &String::from_str(&env, sym), &weight);
    }
    index.deposit(&pool, &Address::generate(&env), &1_000_000);

    let oracle = MockOracleClient::new(&env, &env.register(MockOracle, ()));
    for a in assets.iter() {
        oracle.set_price(a, &PRICE);
    }

    // Initial allocation: no trades.
    index.propose_rebalance(&pool);
    assert_eq!(index.execute_rebalance(&pool, &100), RebalanceStatus::Completed);

    Fx { env, index, oracle, pool, assets }
}

fn next_ledger(env: &Env) {
    env.ledger().with_mut(|l| l.sequence_number += 1);
}

fn weights(fx: &Fx) -> [u32; 3] {
    [1, 2, 3].map(|id| fx.index.get_asset(&fx.pool, &id).current_weight_bps)
}

/// Move 2000 bps from A to B and C (A 4000 → 2000, B 3000 → 4000, C 3000 → 4000).
fn retarget(fx: &Fx) {
    fx.index.set_target_weight(&fx.pool, &1, &2000);
    fx.index.set_target_weight(&fx.pool, &2, &4000);
    fx.index.set_target_weight(&fx.pool, &3, &4000);
    fx.index.propose_rebalance(&fx.pool);
}

/// Build the fixture with a venue registered on the same Env.
fn setup_with_venue(impact_bps: i128, max_slippage_bps: u32, tranche_bps: u32) -> (Fx, MockVenueClient<'static>) {
    let fx = setup();
    let v = venue(&fx.env, &fx.assets, impact_bps);
    fx.index.set_execution_config(
        &fx.pool,
        &ExecutionConfig {
            oracle: fx.oracle.address.clone(),
            venues: vec![&fx.env, v.address.clone()],
            max_slippage_bps,
            tranche_bps,
        },
    );
    (fx, v)
}

#[test]
fn large_rebalances_are_tranched_one_step_per_ledger() {
    let (fx, v) = setup_with_venue(20, 100, 500);
    retarget(&fx);

    // 2000 bps moved in 500 bps tranches: 4 tranches across 4 ledgers.
    for step in 1..=4 {
        let status = fx.index.execute_rebalance(&fx.pool, &100);
        if step < 4 {
            assert_eq!(status, RebalanceStatus::TrancheExecuted);
            // A second call in the same ledger waits.
            assert_eq!(fx.index.execute_rebalance(&fx.pool, &100), RebalanceStatus::Waiting);
        } else {
            assert_eq!(status, RebalanceStatus::Completed);
        }
        next_ledger(&fx.env);
    }
    assert_eq!(v.swaps(), 4);
    assert_eq!(weights(&fx), [2000, 4000, 4000]);
    assert!(fx.index.get_rebalance(&fx.pool).executed);
}

#[test]
fn legs_breaching_the_twap_slippage_bound_abort_and_retry_next_ledger() {
    // The venue gives 3% worse than the TWAP; the bound is 1%.
    let (fx, v) = setup_with_venue(300, 100, 1000);
    retarget(&fx);

    assert_eq!(fx.index.execute_rebalance(&fx.pool, &100), RebalanceStatus::LegAborted);
    assert_eq!(weights(&fx), [4000, 3000, 3000]);
    assert_eq!(v.swaps(), 0);
    assert_eq!(fx.index.execute_rebalance(&fx.pool, &100), RebalanceStatus::Waiting);

    // Liquidity recovers: the leg executes next ledger.
    v.set_impact(&50);
    next_ledger(&fx.env);
    assert_eq!(fx.index.execute_rebalance(&fx.pool, &100), RebalanceStatus::TrancheExecuted);
    assert_eq!(v.swaps(), 1);
}

#[test]
fn caller_slippage_cannot_exceed_the_configured_ceiling() {
    let (fx, _v) = setup_with_venue(300, 100, 1000);
    retarget(&fx);
    // Asking for 10% tolerance is capped at the configured 1%.
    assert_eq!(fx.index.execute_rebalance(&fx.pool, &1000), RebalanceStatus::LegAborted);
}

/// A searcher front-runs a leg by moving venue spot ahead of it. The minimum
/// output comes from the oracle TWAP, so the manipulated leg aborts instead of
/// filling at the worse price, and the searcher has nothing to unwind against.
#[test]
fn sandwiching_a_rebalance_leg_fails_against_the_twap_bound() {
    let (fx, v) = setup_with_venue(10, 100, 2000);
    retarget(&fx);
    let leg = fx.index.get_rebalance(&fx.pool).legs.get(0).unwrap();
    let buy = fx.assets[(leg.to_asset - 1) as usize].clone();

    // Front-run: push the bought component's venue price up 5%.
    v.set_spot(&buy, &(PRICE * 105 / 100));
    assert_eq!(fx.index.execute_rebalance(&fx.pool, &100), RebalanceStatus::LegAborted);
    assert_eq!(v.swaps(), 0);

    // Searcher unwinds; the next ledger fills near the TWAP.
    v.set_spot(&buy, &PRICE);
    next_ledger(&fx.env);
    assert_eq!(fx.index.execute_rebalance(&fx.pool, &100), RebalanceStatus::TrancheExecuted);
    let report = fx.index.get_last_execution(&fx.pool).unwrap();
    assert!(report.slippage_bps <= 100, "slippage {}", report.slippage_bps);
}

#[test]
fn tranches_route_to_the_venue_quoting_the_most_output() {
    let fx = setup();
    let shallow = venue(&fx.env, &fx.assets, 80);
    let deep = venue(&fx.env, &fx.assets, 20);
    fx.index.set_execution_config(
        &fx.pool,
        &ExecutionConfig {
            oracle: fx.oracle.address.clone(),
            venues: vec![&fx.env, shallow.address.clone(), deep.address.clone()],
            max_slippage_bps: 100,
            tranche_bps: 2000,
        },
    );
    retarget(&fx);
    fx.index.execute_rebalance(&fx.pool, &100);
    assert_eq!(deep.swaps(), 1);
    assert_eq!(shallow.swaps(), 0);
    assert_eq!(fx.index.get_last_execution(&fx.pool).unwrap().venue, deep.address);
}

#[test]
fn execution_reports_record_target_versus_achieved() {
    let (fx, _v) = setup_with_venue(25, 100, 1000);
    retarget(&fx);
    fx.index.execute_rebalance(&fx.pool, &100);

    let report = fx.index.get_last_execution(&fx.pool).unwrap();
    // 10% of 1,000,000 TVL at a TWAP of 1.0 on both sides.
    assert_eq!(report.amount_in, 100_000);
    assert_eq!(report.target_out, 100_000);
    assert_eq!(report.min_out, 99_000);
    assert_eq!(report.achieved_out, 99_750);
    assert_eq!(report.slippage_bps, 25);
}

#[test]
fn lane_order_is_a_committed_permutation_and_is_followed() {
    let (fx, _v) = setup_with_venue(10, 100, 10_000);
    retarget(&fx);
    let proposal = fx.index.get_rebalance(&fx.pool);

    // The published commitment is the hash of the committed order.
    let expected: BytesN<32> = fx.env.crypto().sha256(&proposal.legs.clone().to_xdr(&fx.env)).into();
    assert_eq!(proposal.order_commitment, expected);

    // A 2000 bps shift out of A splits into one leg per buy-side component.
    let mut to: [u32; 2] = [proposal.legs.get(0).unwrap().to_asset, proposal.legs.get(1).unwrap().to_asset];
    to.sort_unstable();
    assert_eq!(proposal.legs.len(), 2);
    assert_eq!(to, [2, 3]);

    // Execution follows the committed order.
    for leg in proposal.legs.iter() {
        fx.index.execute_rebalance(&fx.pool, &100);
        assert_eq!(fx.index.get_last_execution(&fx.pool).unwrap().to_asset, leg.to_asset);
        next_ledger(&fx.env);
    }
    assert!(fx.index.get_rebalance(&fx.pool).executed);
}

#[test]
fn targets_must_sum_to_one_hundred_percent() {
    let (fx, _v) = setup_with_venue(10, 100, 1000);
    fx.index.set_target_weight(&fx.pool, &1, &5000);
    assert_eq!(
        fx.index.try_propose_rebalance(&fx.pool),
        Err(Ok(IndexTokenError::InvalidTargetWeight))
    );
}

#[test]
fn tranches_need_an_execution_config() {
    let fx = setup();
    retarget(&fx);
    assert_eq!(
        fx.index.try_execute_rebalance(&fx.pool, &100),
        Err(Ok(IndexTokenError::ExecutionNotConfigured))
    );
}
