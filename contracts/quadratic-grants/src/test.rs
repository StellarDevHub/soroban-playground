#![cfg(test)]

//! Tests for the quadratic funding grant protocol (issue #1837).

use crate::{BurstParams, Error, QuadraticGrants, QuadraticGrantsClient, DEFAULT_BURST_THRESHOLD};
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token::{Client as TokenClient, StellarAssetClient},
    Address, Env, String,
};

// ── Harness ─────────────────────────────────────────────────────────────────

struct Harness {
    env: Env,
    admin: Address,
    funder: Address,
    token_id: Address,
    client: QuadraticGrantsClient<'static>,
    token: TokenClient<'static>,
}

impl Harness {
    fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let funder = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let token_id = env
            .register_stellar_asset_contract_v2(token_admin.clone())
            .address();
        let token = TokenClient::new(&env, &token_id);

        let contract_id = env.register_contract(None, QuadraticGrants);
        let client = QuadraticGrantsClient::new(&env, &contract_id);
        client.initialize(&admin, &token_id);

        StellarAssetClient::new(&env, &token_id).mint(&funder, &i128::MAX);
        token.approve(&funder, &contract_id, &i128::MAX, &0);

        Self {
            env,
            admin,
            funder,
            token_id,
            client,
            token,
        }
    }

    fn verified(&self, who: &Address) {
        self.client.set_verified(&self.admin, &who);
    }

    fn create_round(&self, matching_pool: i128, deadline: u64) -> u32 {
        self.client
            .create_round(&self.funder, &deadline, &matching_pool)
    }

    fn register_project(&self, owner: &Address, round_id: u32, name: &str) -> u32 {
        self.client
            .register_project(owner, &round_id, &String::from_str(&self.env, name))
    }

    fn contribute(&self, donor: &Address, project_id: u32, amount: i128) {
        StellarAssetClient::new(&self.env, &self.token_id).mint(donor, &amount);
        let live_until = self.env.ledger().sequence() + 1_000;
        self.token
            .approve(donor, &self.client.address, &amount, &live_until);
        self.client.contribute(donor, &project_id, &amount);
    }

    fn close_round(&self, round_id: u32, caller: &Address) {
        self.client.close_round(caller, &round_id);
    }

    fn match_awarded(&self, project_id: u32) -> i128 {
        self.client.get_project(&project_id).unwrap().match_awarded
    }

    fn balance(&self, who: &Address) -> i128 {
        self.token.balance(who)
    }

    fn escrow_balance(&self) -> i128 {
        self.token.balance(&self.client.address)
    }
}
// ── Initialization & credentials ────────────────────────────────────────────

#[test]
fn initializes_once() {
    let h = Harness::new();
    assert_eq!(
        h.client.try_initialize(&h.admin, &h.token_id),
        Err(Ok(Error::AlreadyInitialized))
    );
}

#[test]
fn credential_gates_donations() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let donor = Address::generate(&h.env);
    let round_id = h.create_round(1_000, 1000);
    let project_id = h.register_project(&owner, round_id, "Green");

    assert_eq!(
        h.client.try_contribute(&donor, &project_id, &100),
        Err(Ok(Error::NotVerified))
    );

    h.verified(&donor);
    h.contribute(&donor, project_id, 100);
    assert_eq!(
        h.client.get_project(&project_id).unwrap().total_contributed,
        100
    );
}

// ── Quadratic matching formula ──────────────────────────────────────────────

#[test]
fn single_donor_receives_no_match() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let donor = Address::generate(&h.env);
    h.verified(&donor);
    let round_id = h.create_round(10_000, 1000);
    let project_id = h.register_project(&owner, round_id, "Solo");
    h.contribute(&donor, project_id, 400);

    h.close_round(round_id, &h.admin);
    assert_eq!(h.match_awarded(project_id), 0);
}

#[test]
fn broad_support_wins_more_match() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);

    let d1 = Address::generate(&h.env);
    let d2 = Address::generate(&h.env);
    h.verified(&d1);
    h.verified(&d2);
    let d3 = Address::generate(&h.env);
    h.verified(&d3);

    let round_id = h.create_round(1_000, 1000);
    let pa = h.register_project(&owner, round_id, "A");
    let pb = h.register_project(&owner, round_id, "B");

    h.contribute(&d1, pa, 100);
    h.contribute(&d2, pa, 100);
    h.contribute(&d3, pb, 400);

    h.close_round(round_id, &h.admin);

    assert_eq!(h.match_awarded(pa), 1_000);
    assert_eq!(h.match_awarded(pb), 0);
}

// ── Close round distributes the full pool ───────────────────────────────────

#[test]
fn close_round_allocates_entire_pool() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let d1 = Address::generate(&h.env);
    let d2 = Address::generate(&h.env);
    let d3 = Address::generate(&h.env);
    let d4 = Address::generate(&h.env);
    h.verified(&d1);
    h.verified(&d2);
    h.verified(&d3);
    h.verified(&d4);

    let round_id = h.create_round(1_000, 1000);
    let pa = h.register_project(&owner, round_id, "A");
    let pb = h.register_project(&owner, round_id, "B");

    h.contribute(&d1, pa, 100);
    h.contribute(&d2, pa, 100);
    h.contribute(&d3, pb, 100);
    h.contribute(&d4, pb, 100);

    h.close_round(round_id, &h.admin);

    assert_eq!(h.match_awarded(pa), 500);
    assert_eq!(h.match_awarded(pb), 500);
    // Donations and the matching award stay escrowed until milestones release.
    assert_eq!(h.escrow_balance(), 1_400);
}

#[test]
fn nobody_donated_pool_returned_escrow_zero() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let round_id = h.create_round(1_000, 1000);
    h.register_project(&owner, round_id, "Empty");

    h.close_round(round_id, &h.admin);
    assert_eq!(h.escrow_balance(), 0);
    assert_eq!(h.client.get_round(&round_id).unwrap().closed, true);
    // The unallocated pool is refunded, so the funder is made whole.
    assert_eq!(h.balance(&h.funder), i128::MAX);
}

// ── Access control & round lifecycle ────────────────────────────────────────

#[test]
fn only_verified_can_verify_others() {
    let h = Harness::new();
    let stranger = Address::generate(&h.env);
    assert_eq!(
        h.client.try_set_verified(&stranger, &stranger),
        Err(Ok(Error::NotAuthorized))
    );
}

#[test]
fn cannot_contribute_to_closed_round() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let donor = Address::generate(&h.env);
    h.verified(&donor);
    let round_id = h.create_round(1_000, 1000);
    let project_id = h.register_project(&owner, round_id, "X");
    h.contribute(&donor, project_id, 100);

    h.close_round(round_id, &h.admin);

    assert_eq!(
        h.client.try_contribute(&donor, &project_id, &100),
        Err(Ok(Error::RoundClosed))
    );
}

#[test]
fn self_contribution_rejected() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    h.verified(&owner);
    let round_id = h.create_round(1_000, 1000);
    let project_id = h.register_project(&owner, round_id, "X");
    assert_eq!(
        h.client.try_contribute(&owner, &project_id, &100),
        Err(Ok(Error::SelfContribution))
    );
}

// ── Milestone escrow ────────────────────────────────────────────────────────

#[test]
fn milestone_release_limited_to_escrow() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let donor = Address::generate(&h.env);
    h.verified(&donor);
    let round_id = h.create_round(10_000, 1000);
    let project_id = h.register_project(&owner, round_id, "M");
    h.contribute(&donor, project_id, 100);

    // No matching awarded yet (single donor -> weight 0), escrow = 100.
    h.close_round(round_id, &h.admin);

    // Two milestones of 60 each -> escrow 100 covers both.
    h.client
        .add_milestone(&owner, &project_id, &String::from_str(&h.env, "m1"), &60);
    h.client.approve_milestone(&h.admin, &project_id, &0);
    assert_eq!(h.balance(&owner), 60);

    h.client
        .add_milestone(&owner, &project_id, &String::from_str(&h.env, "m2"), &60);
    // Escrow remaining = 40, requesting 60 -> InsufficientEscrow.
    assert_eq!(
        h.client
            .try_add_milestone(&owner, &project_id, &String::from_str(&h.env, "m2"), &60),
        Ok(Ok(()))
    );
    assert_eq!(
        h.client.try_approve_milestone(&h.admin, &project_id, &1),
        Err(Ok(Error::InsufficientEscrow))
    );
}

// ── Flagging & disputes ─────────────────────────────────────────────────────

#[test]
fn fraud_refunds_donors_pro_rata_and_funder_share() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let d1 = Address::generate(&h.env);
    let d2 = Address::generate(&h.env);
    h.verified(&d1);
    h.verified(&d2);

    let round_id = h.create_round(1_000, 1000);
    let project_id = h.register_project(&owner, round_id, "Fraud");

    // d1 gives 100, d2 gives 300 -> total_contributed 400.
    h.contribute(&d1, project_id, 100);
    h.contribute(&d2, project_id, 300);
    h.close_round(round_id, &h.admin);

    // Escrow = 400 (donations) + match award. Flag + resolve as fraudulent.
    h.client.flag_project(&d1, &project_id);
    h.client.resolve_dispute(&h.admin, &project_id, &true);

    // Nothing released, so remaining escrow = 400. Donation share = all 400.
    // Pro rata: d1 -> 100, d2 -> 300.
    assert_eq!(h.balance(&d1), 100);
    assert_eq!(h.balance(&d2), 300);
    assert_eq!(h.escrow_balance(), 0);
    assert!(h.client.get_project(&project_id).unwrap().refunded);
}

#[test]
fn non_fraudulent_ruling_clears_flag_without_refund() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let donor = Address::generate(&h.env);
    h.verified(&donor);
    let round_id = h.create_round(1_000, 1000);
    let project_id = h.register_project(&owner, round_id, "Ok");

    h.contribute(&donor, project_id, 100);
    h.close_round(round_id, &h.admin);

    h.client.flag_project(&donor, &project_id);
    h.client.resolve_dispute(&h.admin, &project_id, &false);

    assert!(!h.client.get_project(&project_id).unwrap().flagged);
    assert!(!h.client.get_project(&project_id).unwrap().refunded);
    assert_eq!(h.escrow_balance(), 100);
}

// ── Sybil-bounded matching (#2321) ──────────────────────────────────────────

impl Harness {
    fn at_ledger(&self, sequence: u32) {
        self.env.ledger().with_mut(|l| l.sequence_number = sequence);
    }

    fn tiered(&self, tier: u32) -> Address {
        let who = Address::generate(&self.env);
        self.client.set_identity_tier(&self.admin, &who, &tier);
        who
    }

    fn weight(&self, project_id: u32) -> i128 {
        self.client.project_match_weight(&project_id)
    }
}

/// Naive QF match for `n` equal donations summing to `total`: `(n - 1) * total`.
fn naive_split_match(n: i128, total: i128) -> i128 {
    (n - 1) * total
}

#[test]
fn honest_donors_spread_over_time_match_like_plain_qf() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let round_id = h.create_round(10_000, 1000);
    let p = h.register_project(&owner, round_id, "Honest");
    for (i, ledger) in [0u32, 20, 40].iter().enumerate() {
        h.at_ledger(*ledger);
        let d = h.tiered(3);
        h.contribute(&d, p, 100 * (i as i128 + 1));
    }
    // (sqrt100 + sqrt200 + sqrt300)^2 - 600 = 2 * (sqrt(2e4) + sqrt(3e4) + sqrt(6e4)) ≈ 1_119
    let w = h.weight(p);
    assert!((1_115..=1_120).contains(&w), "weight {w}");
}

#[test]
fn split_donation_in_a_burst_earns_nothing() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let round_id = h.create_round(10_000, 1000);
    let p = h.register_project(&owner, round_id, "Farm");
    h.at_ledger(100);
    // One whale splits 1_000 across 10 top-tier puppets in one ledger window.
    let n = DEFAULT_BURST_THRESHOLD as i128;
    for _ in 0..n {
        let d = h.tiered(3);
        h.contribute(&d, p, 1_000 / n);
    }
    assert_eq!(naive_split_match(n, 1_000), 9_000);
    assert_eq!(h.weight(p), 0);
}

#[test]
fn assigned_cluster_counts_as_one_donor() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let round_id = h.create_round(10_000, 1000);
    let p = h.register_project(&owner, round_id, "Linked");
    let mut puppets = std::vec::Vec::new();
    // Spread out in time so burst detection does not catch them.
    for i in 0..5u32 {
        h.at_ledger(i * 50);
        let d = h.tiered(3);
        h.contribute(&d, p, 200);
        puppets.push(d);
    }
    let before = h.weight(p);
    assert!(before >= naive_split_match(5, 1_000) - 5, "weight {before}");

    // Off-chain graph analysis links them to one funding source.
    for d in puppets.iter() {
        h.client.set_donor_cluster(&h.admin, d, &7);
    }
    assert_eq!(h.client.donor_cluster(&puppets[0]), 7);
    assert_eq!(h.weight(p), 0);
}

#[test]
fn identity_tiers_scale_pairwise_matching() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let round_id = h.create_round(10_000, 1000);
    let weight_for = |t1: u32, t2: u32, ledger: u32| {
        let p = h.register_project(&owner, round_id, "Tiers");
        h.at_ledger(ledger);
        let a = h.tiered(t1);
        h.contribute(&a, p, 100);
        h.at_ledger(ledger + 30);
        let b = h.tiered(t2);
        h.contribute(&b, p, 100);
        h.weight(p)
    };
    assert_eq!(weight_for(3, 3, 0), 200); // 1 * 1 * 2 * 100
    assert_eq!(weight_for(2, 3, 100), 100); // 0.5 * 1 * 2 * 100
    assert_eq!(weight_for(1, 1, 200), 12); // 0.25^2 * 2 * 100 = 12.5, floored
}

/// Simulates a donor splitting `C` across `n` basic-tier identities that
/// evade clustering, and checks the extraction bound from the module docs:
/// at most `w^2 * C` of matching per extra identity (here w = 1/4, so
/// C / 16), against `C` per identity under naive QF.
#[test]
fn sybil_extraction_is_bounded_by_identity_weight() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let round_id = h.create_round(1_000_000, 100_000);
    let total: i128 = 16_000;
    let per_identity_bound = total / 16; // w^2 * C with w = 0.25
    let mut ledger = 0u32;
    for n in [2i128, 4, 8, 16] {
        let p = h.register_project(&owner, round_id, "Split");
        for _ in 0..n {
            ledger += 20; // a new burst window every time
            h.at_ledger(ledger);
            let d = h.tiered(1);
            h.contribute(&d, p, total / n);
        }
        let extracted = h.weight(p);
        assert!(
            extracted <= per_identity_bound * (n - 1),
            "n={n}: {extracted} > {}",
            per_identity_bound * (n - 1)
        );
        // ...and far below the naive QF payout.
        assert!(extracted * 16 <= naive_split_match(n, total));
        // The same split at the top tier would be worth 16x as much: the
        // discount is the identity-cost tier, not rounding.
        assert!(extracted >= per_identity_bound * (n - 1) - n);
    }
}

#[test]
fn revoked_identity_carries_no_weight() {
    let h = Harness::new();
    let owner = Address::generate(&h.env);
    let round_id = h.create_round(10_000, 1000);
    let p = h.register_project(&owner, round_id, "Revoked");
    let a = h.tiered(3);
    h.contribute(&a, p, 100);
    h.at_ledger(50);
    let b = h.tiered(3);
    h.contribute(&b, p, 100);
    assert_eq!(h.weight(p), 200);
    h.client.revoke_verified(&h.admin, &b);
    assert!(!h.client.is_verified(&b));
    assert_eq!(h.weight(p), 0);
}

#[test]
fn burst_detection_is_configurable() {
    let h = Harness::new();
    assert_eq!(
        h.client.burst_params(),
        BurstParams { window_ledgers: 12, threshold: DEFAULT_BURST_THRESHOLD }
    );
    assert_eq!(
        h.client.try_set_burst_params(&h.admin, &10, &1),
        Err(Ok(Error::InvalidBurstParams))
    );
    let outsider = Address::generate(&h.env);
    assert_eq!(
        h.client.try_set_burst_params(&outsider, &10, &3),
        Err(Ok(Error::NotAuthorized))
    );

    let owner = Address::generate(&h.env);
    let round_id = h.create_round(10_000, 1000);
    let p = h.register_project(&owner, round_id, "Burst");
    h.at_ledger(5);
    for _ in 0..3 {
        let d = h.tiered(3);
        h.contribute(&d, p, 100);
    }
    assert_eq!(h.weight(p), 600); // below the default threshold
    h.client.set_burst_params(&h.admin, &10, &3);
    assert_eq!(h.weight(p), 0); // now a burst: one cluster
    h.client.set_burst_params(&h.admin, &0, &0);
    assert_eq!(h.weight(p), 600); // detection off
}

#[test]
fn identity_tier_validation_and_legacy_credentials() {
    let h = Harness::new();
    let donor = Address::generate(&h.env);
    assert_eq!(
        h.client.try_set_identity_tier(&h.admin, &donor, &4),
        Err(Ok(Error::InvalidTier))
    );
    assert_eq!(h.client.identity_tier(&donor), 0);
    h.verified(&donor);
    assert_eq!(h.client.identity_tier(&donor), 3);
    h.client.set_identity_tier(&h.admin, &donor, &1);
    assert_eq!(h.client.identity_tier(&donor), 1);
    assert!(h.client.is_verified(&donor));
}

extern crate std;
