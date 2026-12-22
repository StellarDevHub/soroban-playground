#![cfg(test)]

//! Tests for the hierarchical IP royalty splitter (issue #1836).
//!
//! The suite is organised around the contract's guarantees: exact
//! conservation across nested tiers, pull-payment isolation from beneficiary
//! contracts, multi-token withdrawal, and immutable vs updatable terms.

extern crate std;

use crate::{Child, Error, Node, RoyaltySplitter, RoyaltySplitterClient, MAX_AMOUNT};
use soroban_sdk::{
    contract, contractimpl,
    testutils::Address as _,
    token::{Client as TokenClient, StellarAssetClient},
    vec, Address, Env, Vec,
};

// ── Harness ─────────────────────────────────────────────────────────────────

struct Harness {
    admin: Address,
    payer: Address,
    token_id: Address,
    client: RoyaltySplitterClient<'static>,
    token: TokenClient<'static>,
}

impl Harness {
    /// Deploy with `tree`, mint `funds` to the payer and approve the
    /// splitter to pull them.
    fn new(env: &Env, updatable: bool, tree: &Node, funds: i128) -> Self {
        // The tree's addresses and vectors live in the caller's `env`, so the
        // contract must be deployed into that same environment.
        let env = env.clone();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let payer = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let token_id = env
            .register_stellar_asset_contract_v2(token_admin)
            .address();
        let token = TokenClient::new(&env, &token_id);

        let contract_id = env.register_contract(None, RoyaltySplitter);
        let client = RoyaltySplitterClient::new(&env, &contract_id);
        client.initialize(&admin, &updatable, tree);

        StellarAssetClient::new(&env, &token_id).mint(&payer, &funds);
        token.approve(&payer, &contract_id, &i128::MAX, &0);

        Self {
            admin,
            payer,
            token_id,
            client,
            token,
        }
    }

    fn distribute(&self, amount: i128) {
        self.client.distribute(&self.payer, &self.token_id, &amount);
    }

    /// Claim for `who`, returning 0 when nothing is owed. Keeps the
    /// conservation-sweep loops readable.
    fn claim_if_any(&self, who: &Address) -> i128 {
        match self.client.try_claim(who, &self.token_id) {
            Ok(Ok(amount)) => amount,
            _ => 0,
        }
    }

    fn balance(&self, who: &Address) -> i128 {
        self.token.balance(who)
    }

    fn contract_balance(&self) -> i128 {
        self.token.balance(&self.client.address)
    }
}

// ── Tree builders ───────────────────────────────────────────────────────────

/// Root: 40% to a 4-member band (2500 bps each), 60% to the producer.
fn band_tree(env: &Env) -> (Node, Vec<Address>, Address) {
    let mut members = Vec::new(env);
    let mut band_children = Vec::new(env);
    for _ in 0..4 {
        let member = Address::generate(env);
        members.push_back(member.clone());
        band_children.push_back(Child {
            share_bps: 2500,
            node: Node::Beneficiary(member),
        });
    }
    let producer = Address::generate(env);
    let root = Node::Splitter(vec![
        env,
        Child {
            share_bps: 4000,
            node: Node::Splitter(band_children),
        },
        Child {
            share_bps: 6000,
            node: Node::Beneficiary(producer.clone()),
        },
    ]);
    (root, members, producer)
}

// ── Zero truncation across multi-tier hierarchies ───────────────────────────

#[test]
fn nested_split_has_zero_truncation_loss() {
    let env = Env::default();
    let (root, members, producer) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 2_000_000);

    // 1_000_001 * 40% = 400_000.4 and * 60% = 600_000.6: the single dust
    // unit goes to the larger fractional part (largest-remainder method), so
    // the producer gets 600_001 and the band exactly 400_000, which its four
    // members split evenly with no dust.
    h.distribute(1_000_001);

    for i in 0..4 {
        assert_eq!(
            h.client.claimable(&members.get(i).unwrap(), &h.token_id),
            100_000
        );
    }
    assert_eq!(h.client.claimable(&producer, &h.token_id), 600_001);

    let distributed_total: i128 = (0..4)
        .map(|i| h.client.claimable(&members.get(i).unwrap(), &h.token_id))
        .sum::<i128>()
        + h.client.claimable(&producer, &h.token_id);
    assert_eq!(distributed_total, 1_000_001, "every stroop must be routed");
    assert_eq!(h.contract_balance(), 1_000_001);
}

#[test]
fn conserves_value_for_every_remainder_across_three_levels() {
    let env = Env::default();
    let (root, leaves) = three_level_tree(&env);
    let h = Harness::new(&env, true, &root, 100_000);

    for amount in 1..=60i128 {
        h.distribute(amount);

        let owed: i128 = leaves
            .iter()
            .map(|leaf| h.client.claimable(&leaf, &h.token_id))
            .sum();
        assert_eq!(owed, amount, "preview credit mismatch for {amount}");

        let claimed: i128 = leaves.iter().map(|leaf| h.claim_if_any(&leaf)).sum();
        assert_eq!(claimed, amount, "claim mismatch for {amount}");
        assert_eq!(h.contract_balance(), 0, "escrow drained for {amount}");
    }
}

#[test]
fn preview_split_matches_actual_distribution() {
    let env = Env::default();
    let (root, members, producer) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000_000);

    let credits = h.client.preview_split(&root, &99_999);
    let preview_total: i128 = credits.iter().map(|(_, amount)| amount).sum();
    assert_eq!(preview_total, 99_999);

    h.distribute(99_999);
    for (address, amount) in credits.iter() {
        assert_eq!(h.client.claimable(&address, &h.token_id), amount);
    }
    let _ = (members, producer);
}

#[test]
fn single_leaf_receives_everything() {
    let env = Env::default();
    let leaf = Address::generate(&env);
    let root = Node::Beneficiary(leaf.clone());
    let h = Harness::new(&env, true, &root, 1_000);

    h.distribute(777);
    assert_eq!(h.client.claimable(&leaf, &h.token_id), 777);
}

#[test]
fn successive_distributions_accumulate() {
    let env = Env::default();
    let (root, members, producer) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 10_000);

    h.distribute(1_000);
    h.distribute(500);
    let total: i128 = (0..4)
        .map(|i| h.client.claimable(&members.get(i).unwrap(), &h.token_id))
        .sum::<i128>()
        + h.client.claimable(&producer, &h.token_id);
    assert_eq!(total, 1_500);
}

/// root → 3 groups (3334/3333/3333 bps), each group → 3 leaves
/// (3334/3333/3333 bps). Worst-case remainder nesting.
fn three_level_tree(env: &Env) -> (Node, Vec<Address>) {
    let group_bps = [3334u32, 3333, 3333];
    let leaf_bps = [3334u32, 3333, 3333];
    let mut groups = Vec::new(env);
    let mut leaves = Vec::new(env);
    for g in 0..3 {
        let mut children = Vec::new(env);
        for l in 0..3 {
            let leaf = Address::generate(env);
            leaves.push_back(leaf.clone());
            children.push_back(Child {
                share_bps: leaf_bps[l],
                node: Node::Beneficiary(leaf),
            });
        }
        groups.push_back(Child {
            share_bps: group_bps[g],
            node: Node::Splitter(children),
        });
    }
    (Node::Splitter(groups), leaves)
}

// ── Pull-payment model ──────────────────────────────────────────────────────

/// A contract that traps on any call. If `distribute` ever tried to push
/// funds to beneficiaries, this leaf would abort the whole distribution.
#[allow(dead_code)]
#[contract]
pub struct Trap;

#[allow(dead_code)]
#[contractimpl]
impl Trap {
    pub fn never() -> i32 {
        panic!("beneficiary must never be invoked by distribute")
    }
}

#[test]
fn distribution_never_invokes_beneficiary_contracts() {
    let env = Env::default();
    env.mock_all_auths();
    let (_old_root, members, _old_producer) = band_tree(&env);

    // Replace the producer leaf with the trapping contract's address.
    let trap_id = env.register_contract(None, Trap);
    let root = Node::Splitter(vec![
        &env,
        Child {
            share_bps: 4000,
            node: Node::Splitter({
                let mut children = Vec::new(&env);
                for member in members.iter() {
                    children.push_back(Child {
                        share_bps: 2500,
                        node: Node::Beneficiary(member),
                    });
                }
                children
            }),
        },
        Child {
            share_bps: 6000,
            node: Node::Beneficiary(trap_id.clone()),
        },
    ]);

    let h = Harness::new(&env, true, &root, 1_000_000);
    h.distribute(1_000_000);

    // The trapped contract is merely credited, never called.
    assert_eq!(h.client.claimable(&trap_id, &h.token_id), 600_000);
}

#[test]
fn claim_pays_out_and_zeroes_balance() {
    let env = Env::default();
    let leaf = Address::generate(&env);
    let h = Harness::new(&env, true, &Node::Beneficiary(leaf.clone()), 1_000);

    h.distribute(500);
    assert_eq!(h.client.claim(&leaf, &h.token_id), 500);
    assert_eq!(h.balance(&leaf), 500);
    assert_eq!(h.client.claimable(&leaf, &h.token_id), 0);
    assert_eq!(h.contract_balance(), 0);

    // Nothing is owed a second time.
    assert_eq!(
        h.client.try_claim(&leaf, &h.token_id),
        Err(Ok(Error::NothingToClaim))
    );
}

#[test]
fn beneficiaries_withdraw_across_multiple_tokens() {
    let env = Env::default();
    let (root, members, producer) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000_000);

    let usdc_admin = Address::generate(&env);
    let usdc_id = env.register_stellar_asset_contract_v2(usdc_admin).address();
    let usdc = TokenClient::new(&env, &usdc_id);
    StellarAssetClient::new(&env, &usdc_id).mint(&h.payer, &300_000);
    usdc.approve(&h.payer, &h.client.address, &i128::MAX, &0);

    // Same tree, two arbitrary tokens routed independently.
    h.distribute(100_000);
    h.client.distribute(&h.payer, &usdc_id, &300_000);

    let member = members.get(0).unwrap();
    assert_eq!(h.client.claimable(&member, &h.token_id), 10_000);
    assert_eq!(h.client.claimable(&member, &usdc_id), 30_000);

    // Claiming XLM leaves the USDC balance untouched.
    h.claim_if_any(&member);
    assert_eq!(h.client.claimable(&member, &h.token_id), 0);
    assert_eq!(h.client.claimable(&member, &usdc_id), 30_000);

    assert_eq!(h.client.claim(&member, &usdc_id), 30_000);
    assert_eq!(h.balance(&member), 10_000);
    assert_eq!(usdc.balance(&member), 30_000);
    let _ = producer;
}

// ── Configuration terms ─────────────────────────────────────────────────────

#[test]
fn immutable_config_rejects_tree_update() {
    let env = Env::default();
    let (root, ..) = band_tree(&env);
    let h = Harness::new(&env, false, &root, 1_000);
    let new_root = Node::Beneficiary(Address::generate(&env));

    assert_eq!(
        h.client.try_update_tree(&h.admin, &new_root),
        Err(Ok(Error::ImmutableConfig))
    );
}

#[test]
fn updatable_config_replaces_tree() {
    let env = Env::default();
    let old_leaf = Address::generate(&env);
    let new_leaf = Address::generate(&env);
    let h = Harness::new(&env, true, &Node::Beneficiary(old_leaf.clone()), 1_000);

    h.client
        .update_tree(&h.admin, &Node::Beneficiary(new_leaf.clone()));
    h.distribute(400);

    assert_eq!(h.client.claimable(&old_leaf, &h.token_id), 0);
    assert_eq!(h.client.claimable(&new_leaf, &h.token_id), 400);
}

#[test]
fn non_admin_cannot_update_tree() {
    let env = Env::default();
    let (root, ..) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000);
    let stranger = Address::generate(&env);
    let new_root = Node::Beneficiary(Address::generate(&env));

    assert_eq!(
        h.client.try_update_tree(&stranger, &new_root),
        Err(Ok(Error::NotAuthorized))
    );
}

// ── Validation ──────────────────────────────────────────────────────────────

fn init_error(env: &Env, tree: &Node) -> Error {
    let env = env.clone();
    env.mock_all_auths();
    let contract_id = env.register_contract(None, RoyaltySplitter);
    let client = RoyaltySplitterClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    match client.try_initialize(&admin, &true, tree) {
        Err(Ok(e)) => e,
        _ => panic!("expected initialization to fail"),
    }
}

#[test]
fn rejects_bps_not_summing_to_10000() {
    let env = Env::default();
    let tree = Node::Splitter(vec![
        &env,
        Child {
            share_bps: 5000,
            node: Node::Beneficiary(Address::generate(&env)),
        },
        Child {
            share_bps: 4999,
            node: Node::Beneficiary(Address::generate(&env)),
        },
    ]);
    assert_eq!(init_error(&env, &tree), Error::InvalidBps);
}

#[test]
fn rejects_zero_bps_child() {
    let env = Env::default();
    let tree = Node::Splitter(vec![
        &env,
        Child {
            share_bps: 10_000,
            node: Node::Beneficiary(Address::generate(&env)),
        },
        Child {
            share_bps: 0,
            node: Node::Beneficiary(Address::generate(&env)),
        },
    ]);
    assert_eq!(init_error(&env, &tree), Error::InvalidBps);
}

#[test]
fn rejects_empty_splitter() {
    let env = Env::default();
    let tree = Node::Splitter(Vec::new(&env));
    assert_eq!(init_error(&env, &tree), Error::EmptySplitter);
}

#[test]
fn rejects_tree_deeper_than_max_depth() {
    let env = Env::default();
    let mut tree = Node::Beneficiary(Address::generate(&env));
    // 5 nested splitters exceeds MAX_DEPTH (3).
    for _ in 0..5 {
        tree = Node::Splitter(vec![
            &env,
            Child {
                share_bps: 10_000,
                node: tree,
            },
        ]);
    }
    assert_eq!(init_error(&env, &tree), Error::TooDeep);
}

#[test]
fn test_circular_dependency_rejected() {
    let env = Env::default();
    let shared = Address::generate(&env);
    let tree = Node::Splitter(vec![
        &env,
        Child {
            share_bps: 5_000,
            node: Node::Beneficiary(shared.clone()),
        },
        Child {
            share_bps: 5_000,
            node: Node::Beneficiary(shared.clone()),
        },
    ]);
    assert_eq!(init_error(&env, &tree), Error::CircularDependency);
}

#[test]
fn test_deeply_nested_10_party_split() {
    let env = Env::default();
    let mut children = Vec::new(&env);
    let mut addrs = Vec::new(&env);
    for _ in 0..10 {
        let addr = Address::generate(&env);
        addrs.push_back(addr.clone());
        children.push_back(Child {
            share_bps: 1_000,
            node: Node::Beneficiary(addr),
        });
    }
    let tree = Node::Splitter(children);
    let h = Harness::new(&env, false, &tree, 100_000);
    h.distribute(100_000);
    for addr in addrs.iter() {
        assert_eq!(h.claim_if_any(&addr), 10_000);
    }
}

#[test]
fn initialize_is_once_only() {
    let env = Env::default();
    let (root, ..) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000);

    assert_eq!(
        h.client
            .try_initialize(&h.admin, &true, &Node::Beneficiary(Address::generate(&env))),
        Err(Ok(Error::AlreadyInitialized))
    );
}

#[test]
fn rejects_zero_negative_and_oversized_amounts() {
    let env = Env::default();
    let (root, ..) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000);

    assert_eq!(
        h.client.try_distribute(&h.payer, &h.token_id, &0),
        Err(Ok(Error::ZeroAmount))
    );
    assert_eq!(
        h.client.try_distribute(&h.payer, &h.token_id, &-5),
        Err(Ok(Error::ZeroAmount))
    );
    assert_eq!(
        h.client
            .try_distribute(&h.payer, &h.token_id, &(MAX_AMOUNT + 1)),
        Err(Ok(Error::AmountTooLarge))
    );
}

// ── Remainder dust distribution (largest remainder, rotating ties) ─────────

fn flat_tree(env: &Env, bps: &[u32]) -> (Node, Vec<Address>) {
    let mut children = Vec::new(env);
    let mut leaves = Vec::new(env);
    for share in bps {
        let leaf = Address::generate(env);
        leaves.push_back(leaf.clone());
        children.push_back(Child {
            share_bps: *share,
            node: Node::Beneficiary(leaf),
        });
    }
    (Node::Splitter(children), leaves)
}

#[test]
fn dust_goes_to_the_largest_fractional_remainder() {
    let env = Env::default();
    // 7 * [1000, 2000, 7000] bps = [0.7, 1.4, 4.9]: floors 0+1+4 = 5, two
    // dust units go to the 0.9 and 0.7 parts, never to the 0.4 part.
    let (root, leaves) = flat_tree(&env, &[1000, 2000, 7000]);
    let h = Harness::new(&env, true, &root, 1_000);
    h.distribute(7);
    let got: std::vec::Vec<i128> = leaves
        .iter()
        .map(|leaf| h.client.claimable(&leaf, &h.token_id))
        .collect();
    assert_eq!(got, std::vec![1, 1, 5]);
}

#[test]
fn equal_remainders_rotate_between_distributions() {
    let env = Env::default();
    let (root, leaves) = flat_tree(&env, &[2500, 2500, 2500, 2500]);
    let h = Harness::new(&env, true, &root, 1_000);
    // Each distribution of 1 leaves one dust unit among four exact ties; the
    // rotation hands it to a different payee every time.
    for round in 0..4u32 {
        assert_eq!(h.client.rotation(), round);
        h.distribute(1);
    }
    for leaf in leaves.iter() {
        assert_eq!(
            h.client.claimable(&leaf, &h.token_id),
            1,
            "every tie takes a turn"
        );
    }
}

#[test]
fn distribution_reports_dust_in_an_event() {
    use soroban_sdk::{symbol_short, testutils::Events as _, IntoVal};
    let env = Env::default();
    let (root, _) = flat_tree(&env, &[3334, 3333, 3333]);
    let h = Harness::new(&env, true, &root, 1_000);
    h.distribute(2);
    let env = &h.client.env;
    let events = env.events().all();
    let dust = events.iter().find(|(_, topics, _)| {
        *topics == (symbol_short!("splitter"), symbol_short!("dust")).into_val(env)
    });
    let (_, _, data) = dust.expect("dust event");
    let (token, units, rotation): (Address, i128, u32) = soroban_sdk::FromVal::from_val(env, &data);
    assert_eq!((token, units, rotation), (h.token_id.clone(), 2, 0));
}

/// Deterministic pseudo-random generator so the property test is repeatable
/// without extra dependencies.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Splits 10,000 bps into `n` random positive weights.
fn random_bps(rng: &mut Lcg, n: u32) -> std::vec::Vec<u32> {
    let mut cuts: std::vec::Vec<u32> = (0..n - 1).map(|_| 1 + rng.below(9_999) as u32).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut bps = std::vec::Vec::new();
    let mut prev = 0u32;
    for cut in cuts {
        bps.push(cut - prev);
        prev = cut;
    }
    bps.push(10_000 - prev);
    bps
}

#[test]
fn property_random_splits_conserve_value_and_stay_within_one_unit() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register_contract(None, RoyaltySplitter);
    let client = RoyaltySplitterClient::new(&env, &contract_id);
    let mut rng = Lcg(0x5eed);

    for case in 0..200 {
        // A random two-level tree: a flat root whose children are leaves or
        // flat sub-splitters.
        let root_n = 1 + rng.below(8) as u32;
        let root_bps = random_bps(&mut rng, root_n);
        let mut children = Vec::new(&env);
        // (leaf, effective weight as a fraction numerator over 10^8)
        let mut expected: std::vec::Vec<(Address, i128)> = std::vec::Vec::new();
        for share in &root_bps {
            if rng.below(2) == 0 {
                let leaf = Address::generate(&env);
                expected.push((leaf.clone(), *share as i128 * 10_000));
                children.push_back(Child {
                    share_bps: *share,
                    node: Node::Beneficiary(leaf),
                });
            } else {
                let sub_n = 1 + rng.below(6) as u32;
                let sub_bps = random_bps(&mut rng, sub_n);
                let mut sub = Vec::new(&env);
                for s in &sub_bps {
                    let leaf = Address::generate(&env);
                    expected.push((leaf.clone(), *share as i128 * *s as i128));
                    sub.push_back(Child {
                        share_bps: *s,
                        node: Node::Beneficiary(leaf),
                    });
                }
                children.push_back(Child {
                    share_bps: *share,
                    node: Node::Splitter(sub),
                });
            }
        }
        let tree = Node::Splitter(children);
        let amount = 1 + (rng.next() as i128 * rng.next() as i128) % 1_000_000_000_000;
        let credits = client.preview_split(&tree, &amount);

        let total: i128 = credits.iter().map(|(_, a)| a).sum();
        assert_eq!(
            total, amount,
            "case {case}: sum(payments) must equal the amount"
        );
        for (leaf, weight) in &expected {
            let got = credits
                .iter()
                .find(|(a, _)| a == leaf)
                .map(|(_, v)| v)
                .unwrap_or(0);
            let exact_times = amount * weight; // exact share * 10^8
            let diff = (got * 100_000_000 - exact_times).abs();
            // One unit of error per tree level at most (two levels here).
            assert!(
                diff < 2 * 100_000_000,
                "case {case}: leaf off by more than the bound"
            );
        }
    }
}

// ── Governed dust sweep ─────────────────────────────────────────────────────

#[test]
fn total_owed_tracks_distributions_and_claims() {
    let env = Env::default();
    let (root, members, producer) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000_000);
    h.distribute(10_001);
    assert_eq!(h.client.total_owed(&h.token_id), 10_001);
    h.client.claim(&producer, &h.token_id);
    let left: i128 = members
        .iter()
        .map(|m| h.client.claimable(&m, &h.token_id))
        .sum();
    assert_eq!(h.client.total_owed(&h.token_id), left);
    assert_eq!(
        h.client.sweepable(&h.token_id),
        0,
        "distribution never strands dust"
    );
}

#[test]
fn sweep_moves_only_unowed_surplus_after_dormancy() {
    use soroban_sdk::testutils::Ledger as _;
    let env = Env::default();
    let (root, members, producer) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000_000);
    let env = &h.client.env;
    env.ledger().set_timestamp(1_000);
    h.distribute(5_000);

    // 37 units arrive outside `distribute`: owed to nobody.
    StellarAssetClient::new(env, &h.token_id).mint(&h.client.address, &37);
    assert_eq!(h.client.sweepable(&h.token_id), 37);

    let treasury = Address::generate(env);
    assert_eq!(
        h.client.try_sweep_dust(&h.admin, &h.token_id, &treasury),
        Err(Ok(Error::NotDormant))
    );
    assert_eq!(
        h.client.try_sweep_dust(&h.payer, &h.token_id, &treasury),
        Err(Ok(Error::NotAuthorized))
    );

    env.ledger()
        .set_timestamp(1_000 + crate::DUST_SWEEP_DORMANCY_SECS);
    assert_eq!(h.client.sweep_dust(&h.admin, &h.token_id, &treasury), 37);
    assert_eq!(h.balance(&treasury), 37);
    assert_eq!(
        h.client.try_sweep_dust(&h.admin, &h.token_id, &treasury),
        Err(Ok(Error::NothingToSweep))
    );

    // Owed balances are untouched and still claimable in full.
    let claimed: i128 =
        members.iter().map(|m| h.claim_if_any(&m)).sum::<i128>() + h.claim_if_any(&producer);
    assert_eq!(claimed, 5_000);
    assert_eq!(h.contract_balance(), 0);
}

#[test]
fn a_claim_restarts_the_dormancy_clock() {
    use soroban_sdk::testutils::Ledger as _;
    let env = Env::default();
    let (root, _members, producer) = band_tree(&env);
    let h = Harness::new(&env, true, &root, 1_000_000);
    let env = &h.client.env;
    env.ledger().set_timestamp(10);
    h.distribute(1_000);
    StellarAssetClient::new(env, &h.token_id).mint(&h.client.address, &5);
    env.ledger()
        .set_timestamp(10 + crate::DUST_SWEEP_DORMANCY_SECS - 1);
    h.client.claim(&producer, &h.token_id);
    env.ledger()
        .set_timestamp(10 + crate::DUST_SWEEP_DORMANCY_SECS + 1);
    let treasury = Address::generate(env);
    assert_eq!(
        h.client.try_sweep_dust(&h.admin, &h.token_id, &treasury),
        Err(Ok(Error::NotDormant))
    );
}
