use crate::assert_value_conserved;
use proptest::prelude::*;

fn default_config() -> ProptestConfig {
    ProptestConfig::with_cases(10_000)
}

proptest! {
    #![proptest_config(default_config())]

    #[test]
    fn supply_equals_user_and_pool_balances(
        users in prop::collection::vec(0_i128..1_000_000, 0..16),
        pools in prop::collection::vec(0_i128..1_000_000, 0..16),
    ) {
        let total_supply = users.iter().chain(pools.iter()).sum();
        assert_value_conserved(total_supply, &users, &pools, "generated accounting state");
    }

    #[test]
    fn transfers_preserve_supply_after_every_state_change(
        initial_balances in prop::array::uniform4(0_i128..1_000_000),
        transfers in prop::collection::vec((0_usize..4, 0_usize..4, 0_i128..1_000_000), 0..64),
    ) {
        let mut balances = initial_balances;
        let total_supply: i128 = balances.iter().sum();

        for (from, to, requested) in transfers {
            if from != to {
                let amount = requested.min(balances[from]);
                balances[from] -= amount;
                balances[to] += amount;
            }

            assert_value_conserved(
                total_supply,
                &balances[..2],
                &balances[2..],
                "transfer sequence",
            );
        }
    }
}

#[test]
fn mismatched_supply_fails_the_conservation_assertion() {
    let result = std::panic::catch_unwind(|| {
        assert_value_conserved(3, &[1], &[1], "mismatched state");
    });

    assert!(result.is_err());
}

#[test]
fn overflowing_balance_sum_fails_the_conservation_assertion() {
    let result = std::panic::catch_unwind(|| {
        assert_value_conserved(i128::MAX, &[i128::MAX], &[1], "overflowing state");
    });

    assert!(result.is_err());
}
