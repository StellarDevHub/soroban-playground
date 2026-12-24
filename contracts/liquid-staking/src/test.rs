#![cfg(test)]

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::token::{Client as TokenClient, StellarAssetClient};

struct Setup<'a> {
    env: Env,
    admin: Address,
    token: TokenClient<'a>,
    token_admin: StellarAssetClient<'a>,
    pool: LiquidStakingClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let issuer = Address::generate(&env);
    let asset = env.register_stellar_asset_contract_v2(issuer);
    let token = TokenClient::new(&env, &asset.address());
    let token_admin = StellarAssetClient::new(&env, &asset.address());

    let pool_id = env.register_contract(None, LiquidStaking);
    let pool = LiquidStakingClient::new(&env, &pool_id);
    pool.initialize(&admin, &asset.address());

    Setup { env, admin, token, token_admin, pool }
}

fn funded(s: &Setup, amount: i128) -> Address {
    let user = Address::generate(&s.env);
    s.token_admin.mint(&user, &amount);
    user
}

#[test]
fn initializes_with_empty_pool() {
    let s = setup();
    assert_eq!(s.pool.total_pooled(), 0);
    assert_eq!(s.pool.total_stoken(), 0);
    assert_eq!(s.pool.exchange_rate(), 1_000_000_000);
    assert_eq!(s.pool.dead_shares(), 0);
    assert_eq!(s.pool.try_initialize(&s.admin, &s.token.address), Err(Ok(Error::AlreadyInitialized)));
}

#[test]
fn first_stake_must_meet_the_minimum() {
    let s = setup();
    let staker = funded(&s, MIN_INITIAL_DEPOSIT);
    assert_eq!(
        s.pool.try_stake(&staker, &(MIN_INITIAL_DEPOSIT - 1)),
        Err(Ok(Error::InitialDepositTooSmall))
    );
}

#[test]
fn first_stake_locks_dead_shares() {
    let s = setup();
    let staker = funded(&s, MIN_INITIAL_DEPOSIT);

    let minted = s.pool.stake(&staker, &MIN_INITIAL_DEPOSIT);

    assert_eq!(minted, MIN_INITIAL_DEPOSIT - DEAD_SHARES);
    assert_eq!(s.pool.balance_of(&staker), MIN_INITIAL_DEPOSIT - DEAD_SHARES);
    assert_eq!(s.pool.total_stoken(), MIN_INITIAL_DEPOSIT);
    assert_eq!(s.pool.dead_shares(), DEAD_SHARES);

    // Later stakes are not subject to the minimum and lock nothing.
    let second = funded(&s, 10);
    assert_eq!(s.pool.stake(&second, &10), 10);
    assert_eq!(s.pool.dead_shares(), DEAD_SHARES);
}

/// The ERC-4626 inflation attack: dust stake, large donation, then a victim.
#[test]
fn donation_attack_leaves_victim_with_shares_and_bounded_loss() {
    let s = setup();
    let donation: i128 = 1_000_000_000_000;
    let attacker = funded(&s, MIN_INITIAL_DEPOSIT + donation);
    let victim_deposit: i128 = 1_000_000;
    let victim = funded(&s, victim_deposit);

    // 1. Attacker makes the smallest allowed first stake.
    let attacker_shares = s.pool.stake(&attacker, &MIN_INITIAL_DEPOSIT);

    // 2. Attacker donates straight to the contract to inflate the share price.
    s.token.transfer(&attacker, &s.pool.address, &donation);
    let rate_before_skim = s.pool.exchange_rate();

    // The donation is outside the accounting until skimmed...
    assert_eq!(s.pool.total_pooled(), MIN_INITIAL_DEPOSIT);

    // ...and a skim folds in at most MAX_SKIM_BPS of the pool.
    let skimmed = s.pool.skim_surplus();
    assert_eq!(skimmed, MIN_INITIAL_DEPOSIT * MAX_SKIM_BPS / 10_000);
    assert!(s.pool.exchange_rate() <= rate_before_skim * (10_000 + MAX_SKIM_BPS) / 10_000);

    // 3. The victim stakes and still receives shares.
    let victim_shares = s.pool.stake(&victim, &victim_deposit);
    assert!(victim_shares > 0);

    // The victim's loss is bounded: rounding costs at most a stroop or two,
    // nowhere near the deposit.
    let redeemable = s.pool.preview_redeem(&victim_shares);
    assert!(victim_deposit - redeemable <= 2, "victim lost {}", victim_deposit - redeemable);

    // 4. The attack is unprofitable: the attacker cannot get the donation back.
    let attacker_redeemable = s.pool.preview_redeem(&attacker_shares);
    assert!(attacker_redeemable < MIN_INITIAL_DEPOSIT + skimmed);
    assert!(attacker_redeemable + donation > MIN_INITIAL_DEPOSIT + skimmed);
}

#[test]
fn unskimmed_donations_do_not_move_the_share_price() {
    let s = setup();
    let staker = funded(&s, MIN_INITIAL_DEPOSIT);
    s.pool.stake(&staker, &MIN_INITIAL_DEPOSIT);
    let rate = s.pool.exchange_rate();

    let donor = funded(&s, 50_000_000);
    s.token.transfer(&donor, &s.pool.address, &50_000_000);

    assert_eq!(s.pool.exchange_rate(), rate);
    assert_eq!(s.pool.total_pooled(), MIN_INITIAL_DEPOSIT);
}

#[test]
fn skim_is_limited_to_once_per_epoch() {
    let s = setup();
    let staker = funded(&s, MIN_INITIAL_DEPOSIT);
    s.pool.stake(&staker, &MIN_INITIAL_DEPOSIT);

    let donor = funded(&s, 1_000_000);
    s.token.transfer(&donor, &s.pool.address, &1_000_000);

    assert!(s.pool.skim_surplus() > 0);
    assert_eq!(s.pool.try_skim_surplus(), Err(Ok(Error::SkimAlreadyDone)));

    // A new epoch allows another bounded skim.
    s.token_admin.mint(&s.admin, &100);
    s.pool.accrue_epoch_rewards(&100);
    assert!(s.pool.skim_surplus() > 0);
}

#[test]
fn skim_with_no_surplus_adds_nothing() {
    let s = setup();
    let staker = funded(&s, MIN_INITIAL_DEPOSIT);
    s.pool.stake(&staker, &MIN_INITIAL_DEPOSIT);
    assert_eq!(s.pool.skim_surplus(), 0);
    assert_eq!(s.pool.total_pooled(), MIN_INITIAL_DEPOSIT);
}

/// Dead shares keep the supply from returning to dust after everyone exits,
/// so a fresh depositor still cannot be rounded down to zero.
#[test]
fn dead_shares_survive_a_full_exit() {
    let s = setup();
    let first = funded(&s, MIN_INITIAL_DEPOSIT);
    let shares = s.pool.stake(&first, &MIN_INITIAL_DEPOSIT);

    let unbond_id = s.pool.queue_unbond(&first, &shares);
    s.env.ledger().with_mut(|l| l.timestamp += UNBONDING_PERIOD);
    s.pool.claim_unbond(&first, &unbond_id);

    assert_eq!(s.pool.total_stoken(), DEAD_SHARES);
    assert!(s.pool.total_pooled() > 0);

    let next = funded(&s, 1);
    assert!(s.pool.stake(&next, &1) > 0);
}

#[test]
fn exchange_rate_increases_with_rewards() {
    let s = setup();
    let staker = funded(&s, MIN_INITIAL_DEPOSIT);
    s.pool.stake(&staker, &MIN_INITIAL_DEPOSIT);
    let initial = s.pool.exchange_rate();

    s.token_admin.mint(&s.admin, &100_000);
    s.pool.accrue_epoch_rewards(&100_000);

    assert!(s.pool.exchange_rate() > initial);
    assert_eq!(s.pool.current_epoch(), 1);
}

#[test]
fn unbonding_respects_the_cooldown() {
    let s = setup();
    let staker = funded(&s, MIN_INITIAL_DEPOSIT);
    let shares = s.pool.stake(&staker, &MIN_INITIAL_DEPOSIT);
    let unbond_id = s.pool.queue_unbond(&staker, &shares);

    assert_eq!(s.pool.try_claim_unbond(&staker, &unbond_id), Err(Ok(Error::UnbondingNotReady)));

    s.env.ledger().with_mut(|l| l.timestamp += UNBONDING_PERIOD);
    let claimed = s.pool.claim_unbond(&staker, &unbond_id);
    assert!(claimed > 0 && claimed <= MIN_INITIAL_DEPOSIT);
    assert_eq!(s.token.balance(&staker), claimed);
}

#[test]
fn instant_unstake_charges_a_fee() {
    let s = setup();
    let staker = funded(&s, 100_000_000);
    let shares = s.pool.stake(&staker, &100_000_000);

    let gross = s.pool.preview_redeem(&(shares / 100));
    let out = s.pool.instant_unstake(&staker, &(shares / 100));
    // 0.5% fee for a small unstake relative to the pool.
    assert_eq!(out, gross - gross * 50 / 10_000);
}
