#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{BytesN, Env};

struct World {
    env: Env,
    client: EscrowMilestoneClient<'static>,
    token: TokenClient<'static>,
    buyer: Address,
    provider: Address,
    arbitrator: Address,
    project: u64,
}

const DEADLINE: u64 = 10_000;

fn world(amounts: &[i128]) -> World {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(100);
    let admin = Address::generate(&env);
    let buyer = Address::generate(&env);
    let provider = Address::generate(&env);
    let arbitrator = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    StellarAssetClient::new(&env, &token_id).mint(&buyer, &1_000_000_000);
    let id = env.register_contract(None, EscrowMilestone);
    let client = EscrowMilestoneClient::new(&env, &id);
    client.initialize(&admin);
    let project = client.create_project(&buyer, &provider, &arbitrator, &token_id);
    for (i, amount) in amounts.iter().enumerate() {
        client.add_milestone(
            &project,
            &(i as u32),
            &hash(&env, 0xd0 + i as u8),
            amount,
            &DEADLINE,
        );
        client.deposit_milestone(&buyer, &project, &(i as u32));
    }
    World {
        token: TokenClient::new(&env, &token_id),
        env,
        client,
        buyer,
        provider,
        arbitrator,
        project,
    }
}

fn hash(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

#[test]
fn partial_releases_sum_exactly_to_the_milestone_amount() {
    // 1/3 tranches of an odd amount would drift with per-tranche rounding.
    let w = world(&[1_000_001]);
    let paid: i128 = [3_333u32, 3_333, 3_334]
        .iter()
        .map(|bps| w.client.release_partial(&w.buyer, &w.project, &0, bps))
        .sum();
    assert_eq!(paid, 1_000_001);
    assert_eq!(w.token.balance(&w.provider), 1_000_001);
    assert_eq!(w.client.released(&w.project, &0), (1_000_001, 10_000));
    assert_eq!(w.token.balance(&w.client.address), 0, "no dust stranded");
    assert_eq!(
        w.client.milestone_status(&w.project, &0),
        (true, false, false, true)
    );
}

#[test]
fn many_tiny_tranches_never_drift() {
    let w = world(&[7]);
    let mut paid = 0i128;
    for _ in 0..9_999 / 1_111 {
        paid += w.client.release_partial(&w.buyer, &w.project, &0, &1_111);
    }
    // 9 tranches of 1,111 bps = 9,999 bps: floor(7 * 0.9999) = 6.
    assert_eq!(paid, 6);
    // The final 1 bp tranche absorbs the remainder exactly.
    paid += w.client.release_partial(&w.buyer, &w.project, &0, &1);
    assert_eq!(paid, 7);
}

#[test]
fn partial_release_rejects_invalid_bps_and_overrun() {
    let w = world(&[100]);
    assert_eq!(
        w.client.try_release_partial(&w.buyer, &w.project, &0, &0),
        Err(Ok(Error::InvalidBps))
    );
    w.client.release_partial(&w.buyer, &w.project, &0, &6_000);
    assert_eq!(
        w.client
            .try_release_partial(&w.buyer, &w.project, &0, &4_001),
        Err(Ok(Error::InvalidBps))
    );
    assert_eq!(
        w.client
            .try_release_partial(&w.provider, &w.project, &0, &100),
        Err(Ok(Error::InvalidApprover))
    );
}

#[test]
fn full_release_pays_only_the_unreleased_remainder() {
    let w = world(&[1_000]);
    w.client.release_partial(&w.buyer, &w.project, &0, &2_500);
    w.client.approve_milestone(&w.buyer, &w.project, &0);
    w.client.release_milestone(&w.project, &0);
    assert_eq!(w.token.balance(&w.provider), 1_000);
    assert_eq!(
        w.client.try_release_milestone(&w.project, &0),
        Err(Ok(Error::AlreadyReleased))
    );
}

#[test]
fn timeout_release_settles_the_remainder_once() {
    let w = world(&[999]);
    w.client.release_partial(&w.buyer, &w.project, &0, &3_333);
    assert_eq!(
        w.client.try_release_after_timeout(&w.project, &0),
        Err(Ok(Error::TimeoutNotReached))
    );
    w.env.ledger().set_timestamp(DEADLINE);
    w.client.release_after_timeout(&w.project, &0);
    assert_eq!(w.token.balance(&w.provider), 999);
}

#[test]
fn unfunded_milestones_cannot_pay_out() {
    let w = world(&[]);
    w.client
        .add_milestone(&w.project, &0, &hash(&w.env, 1), &500, &DEADLINE);
    w.client.approve_milestone(&w.buyer, &w.project, &0);
    assert_eq!(
        w.client.try_release_milestone(&w.project, &0),
        Err(Ok(Error::NotFunded))
    );
    w.client.deposit_milestone(&w.buyer, &w.project, &0);
    assert_eq!(
        w.client.try_deposit_milestone(&w.buyer, &w.project, &0),
        Err(Ok(Error::AlreadyFunded))
    );
    assert_eq!(
        w.client
            .try_add_milestone(&w.project, &0, &hash(&w.env, 2), &900, &DEADLINE),
        Err(Ok(Error::MilestoneExists))
    );
}

#[test]
fn award_split_divides_the_remainder_exactly() {
    let w = world(&[1_001]);
    w.client.release_partial(&w.buyer, &w.project, &0, &5_000); // pays 500
    w.client.declare_dispute(&w.buyer, &w.project, &0);
    assert_eq!(
        w.client.try_release_partial(&w.buyer, &w.project, &0, &100),
        Err(Ok(Error::Disputed))
    );
    // Remainder 501: buyer floor(501 * 33.33%) = 166, provider 335.
    w.client.award_split(&w.project, &0, &3_333);
    assert_eq!(w.token.balance(&w.provider), 500 + 335);
    assert_eq!(w.token.balance(&w.client.address), 0);
    assert_eq!(
        w.client.try_award_split(&w.project, &0, &0),
        Err(Ok(Error::AlreadyReleased))
    );
    let _ = &w.arbitrator;
}

#[test]
fn cancel_returns_only_unreleased_funds() {
    let w = world(&[1_000, 2_000]);
    w.client.release_partial(&w.buyer, &w.project, &0, &5_000);
    let buyer_before = w.token.balance(&w.buyer);
    w.client.cancel_project(&w.project);
    // 2,500 unreleased: split 1,250 / 1,250.
    assert_eq!(w.token.balance(&w.buyer) - buyer_before, 1_250);
    assert_eq!(w.token.balance(&w.provider), 500 + 1_250);
    assert_eq!(w.token.balance(&w.client.address), 0);
}

#[test]
fn evidence_is_anchored_append_only_and_substitution_is_detectable() {
    let w = world(&[100]);
    let original = hash(&w.env, 0xaa);
    let forged = hash(&w.env, 0xbb);

    assert_eq!(
        w.client
            .submit_evidence(&w.provider, &w.project, &0, &original),
        0
    );
    assert!(w.client.verify_evidence(&w.project, &0, &0, &original));
    // A document swapped after submission hashes differently.
    assert!(!w.client.verify_evidence(&w.project, &0, &0, &forged));

    // A later submission is appended; the original anchor is never replaced.
    assert_eq!(
        w.client.submit_evidence(&w.buyer, &w.project, &0, &forged),
        1
    );
    assert_eq!(
        w.client.evidence(&w.project, &0).get(0),
        Some(original.clone())
    );
    assert!(w.client.verify_evidence(&w.project, &0, &0, &original));
    assert!(!w.client.verify_evidence(&w.project, &0, &5, &original));

    let outsider = Address::generate(&w.env);
    assert_eq!(
        w.client
            .try_submit_evidence(&outsider, &w.project, &0, &original),
        Err(Ok(Error::InvalidApprover))
    );
    assert_eq!(
        w.client.description_hash(&w.project, &0),
        Some(hash(&w.env, 0xd0))
    );
}

#[test]
fn evidence_list_is_bounded() {
    let w = world(&[100]);
    for i in 0..MAX_EVIDENCE {
        w.client
            .submit_evidence(&w.provider, &w.project, &0, &hash(&w.env, i as u8));
    }
    assert_eq!(
        w.client
            .try_submit_evidence(&w.provider, &w.project, &0, &hash(&w.env, 0xff)),
        Err(Ok(Error::TooMuchEvidence))
    );
}

#[test]
fn property_random_tranches_always_sum_to_the_amount() {
    let w = world(&[]);
    // Many contract calls on one env: lift the per-test budget cap.
    w.env.budget().reset_unlimited();
    let mut seed: u64 = 0xabcdef;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 33
    };
    for m in 0..60u32 {
        let amount = 1 + (next() as i128 % 10_000_000);
        w.client
            .add_milestone(&w.project, &m, &hash(&w.env, m as u8), &amount, &DEADLINE);
        w.client.deposit_milestone(&w.buyer, &w.project, &m);
        let mut left = BPS_DENOMINATOR;
        let mut paid = 0i128;
        while left > 0 {
            let bps = 1 + (next() as u32 % left);
            paid += w.client.release_partial(&w.buyer, &w.project, &m, &bps);
            left -= bps;
            assert!(paid <= amount);
        }
        assert_eq!(
            paid, amount,
            "milestone {m}: sum(releases) must equal the amount"
        );
    }
    assert_eq!(w.token.balance(&w.client.address), 0);
}
