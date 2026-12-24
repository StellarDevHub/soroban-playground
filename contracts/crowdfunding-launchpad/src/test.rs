// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

#![cfg(test)]

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger, LedgerInfo},
    token::{Client as TokenClient, StellarAssetClient},
    Address, Env,
};

fn setup() -> (Env, Address, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    // Long-lived entries, so tests can jump past the refund claim window.
    env.ledger().with_mut(|l| {
        l.min_persistent_entry_ttl = 1_000_000;
        l.min_temp_entry_ttl = 1_000_000;
        l.max_entry_ttl = 2_000_000;
    });
    let admin = Address::generate(&env);
    let contributor1 = Address::generate(&env);
    let sale_token = Address::generate(&env);
    // Contributions are escrowed in real tokens, so the payment token is a SAC.
    let payment_token = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    fund(&env, &payment_token, &contributor1, 100_000_000);
    (env, admin, contributor1, sale_token, payment_token)
}

fn fund(env: &Env, token: &Address, to: &Address, amount: i128) {
    StellarAssetClient::new(env, token).mint(to, &amount);
}

fn init_contract(env: &Env, admin: &Address, sale: &Address, pay: &Address) -> Address {
    let contract = env.register_contract(None, CrowdfundingLaunchpad);
    let client = CrowdfundingLaunchpadClient::new(env, &contract);
    let config = Config {
        admin: admin.clone(),
        sale_token: sale.clone(),
        payment_token: pay.clone(),
        soft_cap: 5_000_000,
        hard_cap: 20_000_000,
        base_price: 1_000_000,
        price_step: 1_000_000,
        price_increment: 10_000,
        wl_start_ledger: 10,
        public_start_ledger: 20,
        deadline_ledger: 200,
        cooldown_ledgers: 5,
    };
    client.initialize(&config);
    contract
}

#[test]
fn test_initialize_and_config() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    let config = client.get_config();
    assert_eq!(config.soft_cap, 5_000_000);
    assert_eq!(config.hard_cap, 20_000_000);
    assert_eq!(config.base_price, 1_000_000);

    let state = client.get_state();
    assert_eq!(state.phase, Phase::Whitelist);
    assert_eq!(state.total_raised, 0);
}

#[test]
fn test_double_initialize_fails() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    let result = client.try_initialize(&Config {
        admin: admin.clone(),
        sale_token: sale.clone(),
        payment_token: pay.clone(),
        soft_cap: 5_000_000,
        hard_cap: 20_000_000,
        base_price: 1_000_000,
        price_step: 1_000_000,
        price_increment: 10_000,
        wl_start_ledger: 10,
        public_start_ledger: 20,
        deadline_ledger: 200,
        cooldown_ledgers: 5,
    });
    assert_eq!(result, Err(Ok(Error::AlreadyInitialized)));
}

#[test]
fn test_whitelist_gate() {
    let (env, admin, contributor, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    // Advance to WL phase
    env.ledger().set(LedgerInfo {
        sequence_number: 15,
        timestamp: 1_000,
        ..env.ledger().get()
    });

    // Contributor not yet whitelisted
    let result = client.try_contribute(&contributor, &100_000);
    assert_eq!(result, Err(Ok(Error::NotWhitelisted)));

    // Whitelist the contributor
    client.set_whitelist(&admin, &contributor, &true);
    assert!(client.is_whitelisted(&contributor));

    // Now contribution should succeed
    let tokens = client.contribute(&contributor, &100_000);
    assert!(tokens > 0);
    assert_eq!(client.get_contribution(&contributor), 100_000);
}

#[test]
fn test_anti_bot_cooldown() {
    let (env, admin, contributor, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    // Whitelist and advance to WL open
    client.set_whitelist(&admin, &contributor, &true);
    env.ledger().set(LedgerInfo {
        sequence_number: 15,
        timestamp: 1_000,
        ..env.ledger().get()
    });

    client.contribute(&contributor, &10_000);

    // Second immediate purchase blocked by cooldown (ledger 16 < 15+5=20)
    env.ledger().set(LedgerInfo {
        sequence_number: 16,
        timestamp: 1_100,
        ..env.ledger().get()
    });
    let result = client.try_contribute(&contributor, &10_000);
    assert_eq!(result, Err(Ok(Error::CooldownActive)));

    // After cooldown passes it works again
    env.ledger().set(LedgerInfo {
        sequence_number: 21,
        timestamp: 2_000,
        ..env.ledger().get()
    });
    client.contribute(&contributor, &10_000);
}

#[test]
fn test_allocation_cap_enforced() {
    let (env, admin, contributor, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    // Public phase
    env.ledger().set(LedgerInfo {
        sequence_number: 25,
        timestamp: 2_000,
        ..env.ledger().get()
    });

    // Hard-cap = 20_000_000; PUBLIC_CAP_BPS = 500 bps → max 1_000_000
    let result = client.try_contribute(&contributor, &2_000_000);
    assert_eq!(result, Err(Ok(Error::AllocationCapExceeded)));

    // Within cap succeeds
    client.contribute(&contributor, &500_000);
}

#[test]
fn test_successful_campaign_finalization() {
    let (env, admin, _contributor, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    // Public phase; contribute enough to clear soft cap (5_000_000) using multiple contributors
    env.ledger().set(LedgerInfo {
        sequence_number: 25,
        timestamp: 2_000,
        ..env.ledger().get()
    });
    // 5 contributors × 1_000_000 = 5_000_000 = soft_cap
    for _ in 0..5 {
        let c = Address::generate(&env);
        fund(&env, &pay, &c, 1_000_000);
        client.contribute(&c, &1_000_000);
    }

    let state = client.get_state();
    assert_eq!(state.phase, Phase::LiquiditySeed);

    // Admin finalizes after deadline
    env.ledger().set(LedgerInfo {
        sequence_number: 201,
        timestamp: 20_000,
        ..env.ledger().get()
    });
    let phase = client.finalize(&admin);
    assert_eq!(phase, Phase::Finalized);
}

#[test]
fn test_refund_on_soft_cap_failure() {
    let (env, admin, contributor, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    // Public phase
    env.ledger().set(LedgerInfo {
        sequence_number: 25,
        timestamp: 2_000,
        ..env.ledger().get()
    });
    client.contribute(&contributor, &100_000);
    assert_eq!(client.get_contribution(&contributor), 100_000);

    // Soft-cap not reached; finalize after deadline → Refunding
    env.ledger().set(LedgerInfo {
        sequence_number: 201,
        timestamp: 20_000,
        ..env.ledger().get()
    });
    let phase = client.finalize(&admin);
    assert_eq!(phase, Phase::Refunding);

    // Refund returns exact amount, and the tokens actually come back
    let token = TokenClient::new(&env, &pay);
    let before = token.balance(&contributor);
    let refunded = client.refund(&contributor);
    assert_eq!(refunded, 100_000);
    assert_eq!(token.balance(&contributor), before + 100_000);

    // Second refund attempt fails (already zeroed)
    let result = client.try_refund(&contributor);
    assert_eq!(result, Err(Ok(Error::NothingToRefund)));
}

#[test]
fn test_refund_rejected_when_soft_cap_met() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    env.ledger().set(LedgerInfo {
        sequence_number: 25,
        timestamp: 2_000,
        ..env.ledger().get()
    });
    // Reach soft cap
    for _ in 0..5 {
        let c = Address::generate(&env);
        fund(&env, &pay, &c, 1_000_000);
        client.contribute(&c, &1_000_000);
    }

    env.ledger().set(LedgerInfo {
        sequence_number: 201,
        timestamp: 20_000,
        ..env.ledger().get()
    });
    client.finalize(&admin);

    // Contributor who contributed tries to refund → soft cap was met
    let late_c = Address::generate(&env);
    let result = client.try_refund(&late_c);
    assert_eq!(result, Err(Ok(Error::SoftCapMet)));
}

#[test]
fn test_dynamic_price_view() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);

    let price = client.current_price_view();
    // Initial price = base_price = 1_000_000
    assert_eq!(price, 1_000_000);
}

// ── Pull-payment refunds (#2320) ──────────────────────────────────────────────

/// Campaign with a 1_000_000 hard-cap (5 % public wallet cap = 50_000), so the
/// final tranche can push `total_raised` past the hard-cap with 21 wallets.
fn init_oversubscribable(env: &Env, admin: &Address, sale: &Address, pay: &Address) -> Address {
    let contract = env.register_contract(None, CrowdfundingLaunchpad);
    let client = CrowdfundingLaunchpadClient::new(env, &contract);
    client.initialize(&Config {
        admin: admin.clone(),
        sale_token: sale.clone(),
        payment_token: pay.clone(),
        soft_cap: 100_000,
        hard_cap: 1_000_000,
        base_price: 1_000_000,
        price_step: 1_000_000,
        price_increment: 0,
        wl_start_ledger: 10,
        public_start_ledger: 20,
        deadline_ledger: 200,
        cooldown_ledgers: 0,
    });
    contract
}

fn at_ledger(env: &Env, sequence_number: u32) {
    env.ledger().set(LedgerInfo {
        sequence_number,
        timestamp: sequence_number as u64 * 5,
        ..env.ledger().get()
    });
}

/// 21 contributors × 48_000: after 20 the raise stands at 960_000, and the
/// final tranche takes it to 1_008_000, oversubscribing the 1_000_000
/// hard-cap by 8_000.
fn oversubscribe(
    env: &Env,
    client: &CrowdfundingLaunchpadClient,
    pay: &Address,
) -> std::vec::Vec<Address> {
    at_ledger(env, 25);
    let mut contributors = std::vec::Vec::new();
    for _ in 0..21 {
        let c = Address::generate(env);
        fund(env, pay, &c, 48_000);
        client.contribute(&c, &48_000);
        contributors.push(c);
    }
    contributors
}

extern crate std;

#[test]
fn test_oversubscription_refunds_excess_pro_rata_by_pull() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_oversubscribable(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);
    let token = TokenClient::new(&env, &pay);

    let contributors = oversubscribe(&env, &client, &pay);
    assert_eq!(client.get_state().total_raised, 1_008_000);
    assert_eq!(token.balance(&contract), 1_008_000);

    at_ledger(&env, 201);
    assert_eq!(client.finalize(&admin), Phase::Finalized);

    let pool = client.get_refund_pool().unwrap();
    assert_eq!(pool.refundable, 8_000);
    assert_eq!(pool.total_at_close, 1_008_000);

    // Each share = 48_000 * 8_000 / 1_008_000 = 380 (rounded down), for
    // everyone alike, including the early contributors.
    for c in contributors.iter() {
        assert_eq!(client.claimable_refund(c), 380);
    }
    // Claim in reverse order: the amounts do not depend on order.
    for c in contributors.iter().rev() {
        assert_eq!(client.claim_refund(c), 380);
        assert_eq!(token.balance(c), 380);
        assert_eq!(client.claimable_refund(c), 0);
    }
    // Shares never exceed the pool; the remainder is below one unit per claimant.
    let pool = client.get_refund_pool().unwrap();
    assert_eq!(pool.claimed_total, 380 * 21);
    assert!(pool.refundable - pool.claimed_total < 21);
    assert_eq!(token.balance(&contract), 1_008_000 - 380 * 21);
}

#[test]
fn test_double_claim_rejected() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_oversubscribable(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);
    let contributors = oversubscribe(&env, &client, &pay);
    at_ledger(&env, 201);
    client.finalize(&admin);

    client.claim_refund(&contributors[0]);
    assert_eq!(
        client.try_claim_refund(&contributors[0]),
        Err(Ok(Error::NothingToRefund))
    );
    // Someone who never contributed has nothing to claim.
    assert_eq!(
        client.try_claim_refund(&Address::generate(&env)),
        Err(Ok(Error::NothingToRefund))
    );
}

#[test]
fn test_no_refund_pool_when_not_oversubscribed() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);
    at_ledger(&env, 25);
    let c = Address::generate(&env);
    for _ in 0..5 {
        let c = Address::generate(&env);
        fund(&env, &pay, &c, 1_000_000);
        client.contribute(&c, &1_000_000);
    }
    at_ledger(&env, 201);
    assert_eq!(client.finalize(&admin), Phase::Finalized);
    assert_eq!(client.get_refund_pool(), None);
    assert_eq!(client.try_claim_refund(&c), Err(Ok(Error::NothingToRefund)));
}

/// Minimal payment token whose transfers to a blocked receiver revert, to
/// model a contributor whose payout always fails.
mod hostile_token {
    use soroban_sdk::{contract, contractimpl, symbol_short, Address, Env, Map};

    #[contract]
    pub struct HostileToken;

    #[contractimpl]
    impl HostileToken {
        pub fn mint(env: Env, to: Address, amount: i128) {
            let mut b = Self::balances(&env);
            b.set(to.clone(), b.get(to).unwrap_or(0) + amount);
            env.storage().instance().set(&symbol_short!("bal"), &b);
        }

        pub fn block(env: Env, who: Address) {
            env.storage().instance().set(&symbol_short!("blocked"), &who);
        }

        pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
            from.require_auth();
            let blocked: Option<Address> = env.storage().instance().get(&symbol_short!("blocked"));
            if blocked == Some(to.clone()) {
                panic!("receiver reverts");
            }
            let mut b = Self::balances(&env);
            let have = b.get(from.clone()).unwrap_or(0);
            assert!(have >= amount, "insufficient balance");
            b.set(from, have - amount);
            b.set(to.clone(), b.get(to).unwrap_or(0) + amount);
            env.storage().instance().set(&symbol_short!("bal"), &b);
        }

        pub fn balance(env: Env, id: Address) -> i128 {
            Self::balances(&env).get(id).unwrap_or(0)
        }

        fn balances(env: &Env) -> Map<Address, i128> {
            env.storage()
                .instance()
                .get(&symbol_short!("bal"))
                .unwrap_or_else(|| Map::new(env))
        }
    }
}

/// A contributor whose payout reverts (a hostile or broken receiver) can only
/// fail its own claim; everyone else is refunded in full, on schedule.
#[test]
fn test_reverting_receiver_does_not_block_other_refunds() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let sale = Address::generate(&env);
    let pay = env.register_contract(None, hostile_token::HostileToken);
    let sac = hostile_token::HostileTokenClient::new(&env, &pay);
    let token = hostile_token::HostileTokenClient::new(&env, &pay);

    let contract = env.register_contract(None, CrowdfundingLaunchpad);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);
    client.initialize(&Config {
        admin: admin.clone(),
        sale_token: sale,
        payment_token: pay.clone(),
        soft_cap: 10_000_000,
        hard_cap: 20_000_000,
        base_price: 1_000_000,
        price_step: 1_000_000,
        price_increment: 0,
        wl_start_ledger: 10,
        public_start_ledger: 20,
        deadline_ledger: 200,
        cooldown_ledgers: 0,
    });

    at_ledger(&env, 25);
    let hostile = Address::generate(&env);
    sac.mint(&hostile, &300_000);
    client.contribute(&hostile, &300_000);
    let mut honest = std::vec::Vec::new();
    for i in 0..5 {
        let c = Address::generate(&env);
        let amount = 100_000 + i as i128 * 10_000;
        sac.mint(&c, &amount);
        client.contribute(&c, &amount);
        honest.push((c, amount));
    }

    // The soft-cap is missed: everyone is owed their full contribution.
    at_ledger(&env, 201);
    assert_eq!(client.finalize(&admin), Phase::Refunding);

    // The hostile receiver's payout reverts...
    sac.block(&hostile);
    assert!(client.try_claim_refund(&hostile).is_err());
    // ...and its claim is not consumed by the failed attempt.
    assert_eq!(client.claimable_refund(&hostile), 300_000);

    // Everyone else is refunded in full, on schedule.
    for (c, amount) in honest.iter() {
        assert_eq!(client.claim_refund(c), *amount);
        assert_eq!(token.balance(c), *amount);
    }
    assert_eq!(token.balance(&contract), 300_000);
}

#[test]
fn test_claims_close_after_window_and_admin_sweeps_remainder() {
    let (env, admin, _c, sale, pay) = setup();
    let contract = init_oversubscribable(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);
    let token = TokenClient::new(&env, &pay);
    let treasury = Address::generate(&env);
    client.set_treasury(&admin, &treasury);

    let contributors = oversubscribe(&env, &client, &pay);
    at_ledger(&env, 201);
    client.finalize(&admin);
    let deadline = client.get_refund_pool().unwrap().claim_deadline_ledger;
    assert_eq!(deadline, 201 + REFUND_CLAIM_WINDOW_LEDGERS);

    // Only a few claim in time.
    for c in contributors.iter().take(3) {
        client.claim_refund(c);
    }

    // Sweeping before the window closes is rejected; so is a non-admin.
    assert_eq!(client.try_sweep_unclaimed(&admin), Err(Ok(Error::ClaimWindowOpen)));
    at_ledger(&env, deadline + 1);
    assert_eq!(
        client.try_sweep_unclaimed(&contributors[5]),
        Err(Ok(Error::Unauthorized))
    );

    // Late claims are refused once the window has closed.
    assert_eq!(
        client.try_claim_refund(&contributors[10]),
        Err(Ok(Error::ClaimWindowClosed))
    );

    let swept = client.sweep_unclaimed(&admin);
    assert_eq!(swept, 8_000 - 3 * 380);
    assert_eq!(token.balance(&treasury), swept);
    assert!(client.get_refund_pool().unwrap().swept);
    assert_eq!(client.try_sweep_unclaimed(&admin), Err(Ok(Error::NothingToSweep)));
    assert_eq!(client.claimable_refund(&contributors[10]), 0);
}

#[test]
fn test_set_treasury_is_admin_only() {
    let (env, admin, contributor, sale, pay) = setup();
    let contract = init_contract(&env, &admin, &sale, &pay);
    let client = CrowdfundingLaunchpadClient::new(&env, &contract);
    assert_eq!(
        client.try_set_treasury(&contributor, &contributor),
        Err(Ok(Error::Unauthorized))
    );
    assert_eq!(client.try_sweep_unclaimed(&admin), Err(Ok(Error::NothingToSweep)));
}
