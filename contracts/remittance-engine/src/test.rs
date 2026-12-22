#![cfg(test)]
// FX deviation circuit breaker with dual-oracle agreement (#2319).

use super::*;
use soroban_sdk::testutils::{Address as _, Events, Ledger as _};
use soroban_sdk::{IntoVal, Val};

const USD: u32 = 1;
const ONE: i128 = RATE_SCALE; // 1.0000000

struct Ctx {
    env: Env,
    client: RemittanceEngineClient<'static>,
    primary: Address,
    secondary: Address,
}

fn setup() -> Ctx {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register_contract(None, RemittanceEngine);
    let client = RemittanceEngineClient::new(&env, &id);
    let admin = Address::generate(&env);
    let primary = Address::generate(&env);
    let secondary = Address::generate(&env);
    client.init(&admin);
    client.configure_fx(
        &admin,
        &FxConfig {
            primary: primary.clone(),
            secondary: secondary.clone(),
            band_bps: 100,      // sources must agree within 1 %
            move_bps: 500,      // joint move > 5 % ...
            window_ledgers: 20, // ... within 20 ledgers trips the breaker
            max_age_ledgers: 10,
        },
    );
    set_ledger(&env, 100);
    Ctx { env, client, primary, secondary }
}

fn set_ledger(env: &Env, seq: u32) {
    env.ledger().with_mut(|l| l.sequence_number = seq);
}

fn quote(c: &Ctx, a: i128, b: i128) -> FxStatus {
    c.client.submit_rate(&c.primary, &USD, &a);
    c.client.submit_rate(&c.secondary, &USD, &b)
}

fn has_event(c: &Ctx, name: soroban_sdk::Symbol) -> bool {
    let expected: soroban_sdk::Vec<Val> = (name, USD).into_val(&c.env);
    c.env
        .events()
        .all()
        .iter()
        .any(|(contract, topics, _)| contract == c.client.address && topics == expected)
}

#[test]
fn agreed_sources_convert_at_the_pool_favourable_side() {
    let c = setup();
    assert_eq!(quote(&c, ONE, ONE + ONE / 200), FxStatus::Agreed); // 0.5 % apart
    let user = Address::generate(&c.env);
    let out = c.client.send(&user, &Address::generate(&c.env), &1_000, &USD);
    assert_eq!(out, 1_000); // priced at the lower quote (1.0), not 1.005
    let r = c.client.get_remittance(&0).unwrap();
    assert_eq!(r.rate, ONE);
}

#[test]
fn flash_spike_on_one_source_blocks_conversion_without_pausing() {
    let c = setup();
    quote(&c, ONE, ONE);
    set_ledger(&c.env, 101);
    // One source prints a manipulated 40 % spike.
    assert_eq!(quote(&c, ONE * 14 / 10, ONE), FxStatus::Disagree);
    assert!(has_event(&c, symbol_short!("fx_dev")));
    let user = Address::generate(&c.env);
    assert_eq!(
        c.client.try_send(&user, &user, &1_000, &USD),
        Err(Ok(Error::RateUnavailable)),
    );
    assert_ne!(c.client.get_fx_state(&USD).status, FxStatus::Paused);

    // The source corrects on the next ledger: conversions resume immediately.
    set_ledger(&c.env, 102);
    assert_eq!(quote(&c, ONE, ONE), FxStatus::Agreed);
    assert_eq!(c.client.send(&user, &user, &1_000, &USD), 1_000);
}

#[test]
fn peg_break_moving_both_sources_trips_the_breaker_and_recovers() {
    let c = setup();
    quote(&c, ONE, ONE);
    let user = Address::generate(&c.env);

    // Both sources jointly drop 30 % within the window (peg break).
    set_ledger(&c.env, 105);
    assert_eq!(quote(&c, ONE * 7 / 10, ONE * 7 / 10), FxStatus::Paused);
    assert!(has_event(&c, symbol_short!("fx_pause")));
    assert_eq!(c.client.try_send(&user, &user, &1_000, &USD), Err(Ok(Error::CircuitOpen)));

    // Still inside the cool-down: stays paused even though sources agree.
    set_ledger(&c.env, 115);
    assert_eq!(quote(&c, ONE * 7 / 10, ONE * 7 / 10), FxStatus::Paused);

    // After the window, with sources reconverged, conversions resume at the new level.
    set_ledger(&c.env, 126);
    assert_eq!(quote(&c, ONE * 7 / 10, ONE * 7 / 10), FxStatus::Agreed);
    assert!(has_event(&c, symbol_short!("fx_resume")));
    assert_eq!(c.client.send(&user, &user, &1_000, &USD), 700);
}

#[test]
fn gradual_moves_outside_the_window_do_not_trip() {
    let c = setup();
    quote(&c, ONE, ONE);
    // 4 % per step, each step in a new window.
    let mut rate = ONE;
    for step in 1..=3u32 {
        set_ledger(&c.env, 100 + step * 25);
        rate = rate * 104 / 100;
        assert_eq!(quote(&c, rate, rate), FxStatus::Agreed);
    }
}

#[test]
fn stale_quotes_block_conversion() {
    let c = setup();
    quote(&c, ONE, ONE);
    set_ledger(&c.env, 111); // 11 ledgers later: older than max_age_ledgers
    let user = Address::generate(&c.env);
    assert_eq!(c.client.try_send(&user, &user, &1_000, &USD), Err(Ok(Error::RateUnavailable)));
}

#[test]
fn only_configured_sources_can_quote() {
    let c = setup();
    let rogue = Address::generate(&c.env);
    assert_eq!(c.client.try_submit_rate(&rogue, &USD, &ONE), Err(Ok(Error::Unauthorized)));
    assert_eq!(c.client.try_submit_rate(&c.primary, &USD, &0), Err(Ok(Error::InvalidRate)));
}

#[test]
fn conversion_requires_both_sources() {
    let c = setup();
    c.client.submit_rate(&c.primary, &USD, &ONE);
    let user = Address::generate(&c.env);
    assert_eq!(c.client.try_send(&user, &user, &1_000, &USD), Err(Ok(Error::RateUnavailable)));
}

#[test]
fn unconfigured_engine_rejects_conversions() {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register_contract(None, RemittanceEngine);
    let client = RemittanceEngineClient::new(&env, &id);
    client.init(&Address::generate(&env));
    let user = Address::generate(&env);
    assert_eq!(client.try_send(&user, &user, &10, &USD), Err(Ok(Error::OracleNotConfigured)));
}

#[test]
fn velocity_limit_still_applies() {
    let c = setup();
    quote(&c, ONE, ONE);
    let user = Address::generate(&c.env);
    c.client.send(&user, &user, &1_000_000, &USD);
    assert_eq!(c.client.try_send(&user, &user, &1, &USD), Err(Ok(Error::VelocityLimit)));
}

#[test]
fn invalid_config_rejected() {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register_contract(None, RemittanceEngine);
    let client = RemittanceEngineClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.init(&admin);
    let same = Address::generate(&env);
    let cfg = FxConfig {
        primary: same.clone(),
        secondary: same,
        band_bps: 100,
        move_bps: 500,
        window_ledgers: 20,
        max_age_ledgers: 10,
    };
    assert_eq!(client.try_configure_fx(&admin, &cfg), Err(Ok(Error::InvalidConfig)));
}
