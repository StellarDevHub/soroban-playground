//! Manipulation-resistance tests: TWAP oracle, deferred slices, manipulation
//! fee, and sandwich simulations at realistic capital sizes.

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};

const RESERVE: i128 = 10_000_000;

fn setup() -> (Env, TwammContractClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register_contract(None, TwammContract);
    let client = TwammContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin, &RESERVE, &RESERVE, &30);
    (env, client)
}

fn advance(env: &Env, ledgers: u32) {
    env.ledger().with_mut(|l| l.sequence_number += ledgers);
}

/// Touch the pool once per ledger so the oracle records observations.
fn warm_up(env: &Env, client: &TwammContractClient, ledgers: u32) {
    for _ in 0..ledgers {
        advance(env, 1);
        client.settle_expired();
    }
}

fn assert_close(actual: i128, expected: i128, tolerance: i128) {
    let diff = (actual - expected).abs();
    assert!(diff <= tolerance, "expected {expected} ± {tolerance}, got {actual}");
}

#[test]
fn log2_and_exp2_are_accurate() {
    assert_eq!(fp_log2(SCALE).unwrap(), 0);
    assert_eq!(fp_log2(2 * SCALE).unwrap(), SCALE);
    assert_eq!(fp_log2(SCALE / 2).unwrap(), -SCALE);
    // log2(3) = 1.584962500721156...
    assert_close(fp_log2(3 * SCALE).unwrap(), 1_584_962_500_721_156_181, 1_000_000);

    for x in [SCALE / 100, SCALE / 3, SCALE, 7 * SCALE / 4, 42 * SCALE, 100 * SCALE] {
        let round_trip = fp_exp2(fp_log2(x).unwrap()).unwrap();
        assert_close(round_trip, x, x / 1_000_000_000);
    }
}

#[test]
fn twap_matches_a_steady_price() {
    let (env, client) = setup();
    warm_up(&env, &client, 40);
    assert_close(client.twap_price(), SCALE, SCALE / 1_000_000_000);
}

#[test]
fn a_spike_reversed_within_one_ledger_does_not_move_the_twap() {
    let (env, client) = setup();
    warm_up(&env, &client, 40);
    let trader = Address::generate(&env);

    // Push A down 30% and back inside the same ledger.
    let b_out = client.swap(&trader, &true, &(RESERVE * 2 / 10), &0);
    client.swap(&trader, &false, &b_out, &0);

    warm_up(&env, &client, 1);
    // Only the small residual from fees can show up.
    assert_close(client.twap_price(), SCALE, SCALE / 1_000);
}

#[test]
fn a_spike_held_for_one_ledger_is_diluted_by_the_window() {
    let (env, client) = setup();
    warm_up(&env, &client, 40);
    let trader = Address::generate(&env);

    let b_out = client.swap(&trader, &true, &(RESERVE * 2 / 10), &0);
    warm_up(&env, &client, 1);
    client.swap(&trader, &false, &b_out, &0);
    warm_up(&env, &client, 1);

    // A ~31% spot drop held for 1 of 30 ledgers moves the geometric mean ~1.2%.
    let twap = client.twap_price();
    assert!(twap < SCALE && twap > SCALE * 98 / 100, "twap {twap}");
}

#[test]
fn harmed_slices_are_deferred_while_spot_is_outside_the_band_and_released_after() {
    let (env, client) = setup();
    warm_up(&env, &client, 40);
    let owner = Address::generate(&env);
    let attacker = Address::generate(&env);

    // Sell 1,000,000 A over 100 ledgers (10,000 A per ledger).
    client.submit_order(&owner, &true, &1_000_000, &100);
    warm_up(&env, &client, 10);
    assert_eq!(client.deferred_flow(), (0, 0));

    // Attacker dumps A, pushing spot well below the band.
    let b_out = client.swap(&attacker, &true, &(RESERVE * 2 / 10), &0);

    // While spot stays depressed the order's A slices are held back.
    advance(&env, 5);
    client.settle_expired();
    let (deferred_a, deferred_b) = client.deferred_flow();
    assert_close(deferred_a, 50_000, 1);
    assert_eq!(deferred_b, 0);

    // Once spot is restored, the deferred flow executes.
    client.swap(&attacker, &false, &b_out, &0);
    warm_up(&env, &client, 1);
    assert_eq!(client.deferred_flow(), (0, 0));
}

#[test]
fn deviating_swaps_pay_a_fee_credited_to_active_orders() {
    let (env, client) = setup();
    warm_up(&env, &client, 40);
    let owner_1 = Address::generate(&env);
    let owner_2 = Address::generate(&env);
    let attacker = Address::generate(&env);

    let order_1 = client.submit_order(&owner_1, &true, &1_000_000, &100);
    let order_2 = client.submit_order(&owner_2, &true, &3_000_000, &100);
    warm_up(&env, &client, 1);

    // A small in-band swap pays no manipulation fee.
    let trader = Address::generate(&env);
    client.swap(&trader, &true, &1_000, &0);
    assert_eq!(client.order_rebate(&order_1), (0, 0));
    assert_eq!(client.order_rebate(&order_2), (0, 0));

    let size = RESERVE / 10;
    client.swap(&attacker, &true, &size, &0);

    let fee = size * MANIPULATION_FEE_BPS / 10_000;
    let (r1, _) = client.order_rebate(&order_1);
    let (r2, _) = client.order_rebate(&order_2);
    // Split 1 : 3 by sell rate, rounding down.
    assert_close(r1, fee / 4, 1);
    assert_close(r2, fee * 3 / 4, 1);

    // Restoring spot toward the TWAP (arbitrage) pays no manipulation fee.
    let before = (client.order_rebate(&order_1), client.order_rebate(&order_2));
    client.swap(&attacker, &false, &(RESERVE / 20), &0);
    assert_eq!((client.order_rebate(&order_1), client.order_rebate(&order_2)), before);
}

/// Sandwich round trip: dump A, hold for `hold` ledgers while a large A-selling
/// TWAMM order runs, then buy A back. Returns the A the attacker ends with.
fn sandwich(attack_size: i128, hold: u32) -> i128 {
    let (env, client) = setup();
    warm_up(&env, &client, 40);
    let owner = Address::generate(&env);
    let attacker = Address::generate(&env);

    // A large long-horizon order: 20% of the pool over 200 ledgers.
    client.submit_order(&owner, &true, &(RESERVE / 5), &200);
    warm_up(&env, &client, 10);

    let b_out = client.swap(&attacker, &true, &attack_size, &0);
    advance(&env, hold);
    client.swap(&attacker, &false, &b_out, &0)
}

#[test]
fn sandwiching_a_twamm_order_is_unprofitable_at_realistic_sizes() {
    // 5%, 10%, 20% and 50% of pool depth: every size that moves spot outside
    // the band. (Smaller trades stay in band, where the order executes normally
    // and only ordinary back-running of its own price impact is possible.)
    for attack_size in [RESERVE / 20, RESERVE / 10, RESERVE / 5, RESERVE / 2] {
        let same_ledger = sandwich(attack_size, 0);
        let held = sandwich(attack_size, 5);

        // The round trip loses money...
        assert!(held < attack_size, "size {attack_size}: {held} back");
        // ...and holding the manipulated price while the order runs gains the
        // attacker nothing over an immediate round trip: the order's slices are
        // deferred instead of executing at the manipulated price.
        assert!(held <= same_ledger, "size {attack_size}: held {held} > same-ledger {same_ledger}");
    }
}

#[test]
fn mul_div_handles_256_bit_intermediates() {
    // 1e25 × 1e25 / 1e18 overflows i128 in the intermediate but not the result.
    let big = 10_000_000 * SCALE;
    assert_eq!(mul_div(big, big, SCALE).unwrap(), 100_000_000_000_000 * SCALE);
    assert_eq!(mul_div(-big, big, SCALE).unwrap(), -100_000_000_000_000 * SCALE);
    assert_eq!(mul_div(7, 3, 2).unwrap(), 10);
    assert_eq!(mul_div(-7, 3, 2).unwrap(), -10);
    assert_eq!(mul_div(i128::MAX, 2, 1), Err(Error::Overflow));
    assert_eq!(mul_div(1, 1, 0), Err(Error::Overflow));
    assert_eq!(fp_sqrt_checked(100 * SCALE).unwrap(), 10 * SCALE);
    assert_eq!(fp_sqrt_checked(mul_div(big, big, SCALE).unwrap()).unwrap(), big);
}
