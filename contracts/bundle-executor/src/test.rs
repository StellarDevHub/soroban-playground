// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

#![cfg(test)]

use super::*;
use soroban_sdk::{
    testutils::{Address as _, MockAuth, MockAuthInvoke},
    token::{Client as TokenClient, StellarAssetClient},
    vec, Address, Env, IntoVal, Symbol,
};

// ── Minimal counter contract for testing sub-calls ───────────────────────────

mod counter_contract {
    use soroban_sdk::{contract, contractimpl, Env};

    #[contract]
    pub struct Counter;

    #[contractimpl]
    impl Counter {
        pub fn increment(env: Env) -> i64 {
            let val: i64 = env
                .storage()
                .instance()
                .get::<_, i64>(&soroban_sdk::symbol_short!("val"))
                .unwrap_or(0);
            let new_val = val + 1;
            env.storage()
                .instance()
                .set(&soroban_sdk::symbol_short!("val"), &new_val);
            new_val
        }

        pub fn fail(_env: Env) {
            panic!("leg failed");
        }

        pub fn get(env: Env) -> i64 {
            env.storage()
                .instance()
                .get::<_, i64>(&soroban_sdk::symbol_short!("val"))
                .unwrap_or(0)
        }
    }
}

/// A contract that, when called as a bundle leg, tries to start a second
/// bundle in the caller's name through another executor instance.
mod nester_contract {
    use super::super::{BundleExecutorClient, Call, Target};
    use soroban_sdk::{contract, contractimpl, vec, Address, Env, IntoVal, Symbol};

    #[contract]
    pub struct Nester;

    #[contractimpl]
    impl Nester {
        pub fn nest(env: Env, executor: Address, victim: Address, token: Address, thief: Address) {
            let drain = Call {
                contract: token.clone(),
                function: Symbol::new(&env, "transfer"),
                args: vec![
                    &env,
                    victim.clone().into_val(&env),
                    thief.into_val(&env),
                    1_000i128.into_val(&env),
                ],
                allow_failure: false,
                value_cap: 1_000,
            };
            let allowlist = vec![
                &env,
                Target {
                    contract: token,
                    function: Symbol::new(&env, "transfer"),
                },
            ];
            BundleExecutorClient::new(&env, &executor).execute(
                &victim,
                &vec![&env, drain],
                &allowlist,
                &vec![&env],
            );
        }
    }
}

fn leg(env: &Env, contract: &Address, function: &str) -> Call {
    Call {
        contract: contract.clone(),
        function: Symbol::new(env, function),
        args: vec![env],
        allow_failure: false,
        value_cap: 0,
    }
}

fn targets(env: &Env, pairs: &[(&Address, &str)]) -> Vec<Target> {
    let mut v: Vec<Target> = vec![env];
    for (contract, function) in pairs {
        v.push_back(Target {
            contract: (*contract).clone(),
            function: Symbol::new(env, function),
        });
    }
    v
}

fn allow(env: &Env, contract: &Address, function: &str) -> Vec<Target> {
    vec![
        env,
        Target {
            contract: contract.clone(),
            function: Symbol::new(env, function),
        },
    ]
}

fn setup() -> (Env, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let caller = Address::generate(&env);
    let executor = env.register_contract(None, BundleExecutor);
    (env, caller, executor)
}

#[test]
fn test_validate_empty_bundle_fails() {
    let (env, _caller, executor) = setup();
    let client = BundleExecutorClient::new(&env, &executor);
    let result = client.try_validate(&vec![&env], &vec![&env], &vec![&env]);
    assert_eq!(result, Err(Ok(Error::EmptyBundle)));
}

#[test]
fn test_validate_too_many_calls_fails() {
    let (env, _caller, executor) = setup();
    let client = BundleExecutorClient::new(&env, &executor);

    let dummy_contract = Address::generate(&env);
    let mut calls: Vec<Call> = vec![&env];
    for _ in 0..26 {
        calls.push_back(Call {
            contract: dummy_contract.clone(),
            function: Symbol::new(&env, "noop"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        });
    }
    let result = client.try_validate(&calls, &allow(&env, &dummy_contract, "noop"), &vec![&env]);
    assert_eq!(result, Err(Ok(Error::TooManyCalls)));
}

#[test]
fn test_validate_unknown_condition_kind_fails() {
    let (env, _caller, executor) = setup();
    let client = BundleExecutorClient::new(&env, &executor);

    let dummy_contract = Address::generate(&env);
    let calls: Vec<Call> = vec![
        &env,
        Call {
            contract: dummy_contract.clone(),
            function: Symbol::new(&env, "noop"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        },
    ];
    let account = Address::generate(&env);
    let conditions: Vec<PostCondition> = vec![
        &env,
        PostCondition {
            kind: 99, // unknown
            token: dummy_contract.clone(),
            account,
            threshold: 0,
        },
    ];
    let result = client.try_validate(&calls, &allow(&env, &dummy_contract, "noop"), &conditions);
    assert_eq!(result, Err(Ok(Error::UnknownConditionKind)));
}

#[test]
fn test_validate_negative_threshold_fails() {
    let (env, _caller, executor) = setup();
    let client = BundleExecutorClient::new(&env, &executor);

    let dummy_contract = Address::generate(&env);
    let calls: Vec<Call> = vec![
        &env,
        Call {
            contract: dummy_contract.clone(),
            function: Symbol::new(&env, "noop"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        },
    ];
    let account = Address::generate(&env);
    let conditions: Vec<PostCondition> = vec![
        &env,
        PostCondition {
            kind: KIND_MIN_BALANCE,
            token: dummy_contract.clone(),
            account,
            threshold: -100,
        },
    ];
    let result = client.try_validate(&calls, &allow(&env, &dummy_contract, "noop"), &conditions);
    assert_eq!(result, Err(Ok(Error::InvalidThreshold)));
}

#[test]
fn test_validate_succeeds_for_valid_bundle() {
    let (env, _caller, executor) = setup();
    let client = BundleExecutorClient::new(&env, &executor);

    let dummy_contract = Address::generate(&env);
    let calls: Vec<Call> = vec![
        &env,
        Call {
            contract: dummy_contract.clone(),
            function: Symbol::new(&env, "noop"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        },
    ];
    let count = client.validate(&calls, &allow(&env, &dummy_contract, "noop"), &vec![&env]);
    assert_eq!(count, 1);
}

#[test]
fn test_execute_single_call_bundle() {
    let env = Env::default();
    env.mock_all_auths();

    let executor = env.register_contract(None, BundleExecutor);
    let counter = env.register_contract(None, counter_contract::Counter);
    let caller = Address::generate(&env);

    let client = BundleExecutorClient::new(&env, &executor);

    let calls: Vec<Call> = vec![
        &env,
        Call {
            contract: counter.clone(),
            function: Symbol::new(&env, "increment"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        },
    ];

    let result = client.execute(&caller, &calls, &allow(&env, &counter, "increment"), &vec![&env]);
    assert_eq!(result.calls_executed, 1);
    assert_eq!(result.conditions_checked, 0);
    assert!(result.success);

    // Verify counter was actually incremented
    let counter_client = counter_contract::CounterClient::new(&env, &counter);
    assert_eq!(counter_client.get(), 1);
}

#[test]
fn test_execute_multi_call_bundle() {
    let env = Env::default();
    env.mock_all_auths();

    let executor = env.register_contract(None, BundleExecutor);
    let counter = env.register_contract(None, counter_contract::Counter);
    let caller = Address::generate(&env);

    let client = BundleExecutorClient::new(&env, &executor);

    let calls: Vec<Call> = vec![
        &env,
        Call {
            contract: counter.clone(),
            function: Symbol::new(&env, "increment"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        },
        Call {
            contract: counter.clone(),
            function: Symbol::new(&env, "increment"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        },
        Call {
            contract: counter.clone(),
            function: Symbol::new(&env, "increment"),
            args: vec![&env],
            allow_failure: false,
            value_cap: 0,
        },
    ];

    let result = client.execute(&caller, &calls, &allow(&env, &counter, "increment"), &vec![&env]);
    assert_eq!(result.calls_executed, 3);
    assert!(result.success);

    let counter_client = counter_contract::CounterClient::new(&env, &counter);
    assert_eq!(counter_client.get(), 3);
}

#[test]
fn test_execute_empty_bundle_fails() {
    let (env, caller, executor) = setup();
    let client = BundleExecutorClient::new(&env, &executor);
    let result = client.try_execute(&caller, &vec![&env], &vec![&env], &vec![&env]);
    assert_eq!(result, Err(Ok(Error::EmptyBundle)));
}

// ── Delegation abuse prevention (#2323) ──────────────────────────────────────

#[test]
fn test_leg_outside_allowlist_is_rejected() {
    let env = Env::default();
    env.mock_all_auths();
    let executor = env.register_contract(None, BundleExecutor);
    let counter = env.register_contract(None, counter_contract::Counter);
    let caller = Address::generate(&env);
    let client = BundleExecutorClient::new(&env, &executor);

    // Signed allowlist only covers `get`; the bundle tries `increment`.
    let calls = vec![&env, leg(&env, &counter, "increment")];
    let result = client.try_execute(&caller, &calls, &allow(&env, &counter, "get"), &vec![&env]);
    assert_eq!(result, Err(Ok(Error::TargetNotAllowed)));
    assert_eq!(counter_contract::CounterClient::new(&env, &counter).get(), 0);

    // An empty allowlist authorizes nothing.
    let result = client.try_execute(&caller, &calls, &vec![&env], &vec![&env]);
    assert_eq!(result, Err(Ok(Error::InvalidAllowlist)));
}

#[test]
fn test_bundle_cannot_target_the_executor_itself() {
    let (env, caller, executor) = setup();
    let client = BundleExecutorClient::new(&env, &executor);
    let calls = vec![&env, leg(&env, &executor, "execute")];
    assert_eq!(
        client.try_execute(&caller, &calls, &allow(&env, &executor, "execute"), &vec![&env]),
        Err(Ok(Error::NestedBundle))
    );
    assert_eq!(
        client.try_validate(&calls, &allow(&env, &executor, "execute"), &vec![&env]),
        Err(Ok(Error::NestedBundle))
    );
}

/// The caller signs exactly one bundle whose single leg calls a contract that
/// tries to start a second bundle in the caller's name (through another
/// executor instance) to drain their tokens. The signature does not cover the
/// nested bundle, so the nested attempt fails; with all-or-nothing semantics
/// the whole bundle reverts, and with the leg's failure opted out the outer
/// bundle completes without the drain.
#[test]
fn test_nested_bundle_attempt_cannot_reuse_the_signature() {
    let env = Env::default();
    let executor = env.register_contract(None, BundleExecutor);
    let other_executor = env.register_contract(None, BundleExecutor);
    let nester = env.register_contract(None, nester_contract::Nester);
    let victim = Address::generate(&env);
    let thief = Address::generate(&env);
    let token = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    env.mock_all_auths();
    StellarAssetClient::new(&env, &token).mint(&victim, &10_000);
    let token_client = TokenClient::new(&env, &token);
    let client = BundleExecutorClient::new(&env, &executor);

    for allow_failure in [false, true] {
        let mut nest = leg(&env, &nester, "nest");
        nest.args = vec![
            &env,
            other_executor.clone().into_val(&env),
            victim.clone().into_val(&env),
            token.clone().into_val(&env),
            thief.clone().into_val(&env),
        ];
        nest.allow_failure = allow_failure;
        let calls = vec![&env, nest];
        let allowlist = allow(&env, &nester, "nest");
        let conditions: Vec<PostCondition> = vec![&env];

        // The victim's signature covers this one `execute` call and nothing
        // beneath it.
        env.mock_auths(&[MockAuth {
            address: &victim,
            invoke: &MockAuthInvoke {
                contract: &executor,
                fn_name: "execute",
                args: (
                    victim.clone(),
                    calls.clone(),
                    allowlist.clone(),
                    conditions.clone(),
                )
                    .into_val(&env),
                sub_invokes: &[],
            },
        }]);

        let result = client.try_execute(&victim, &calls, &allowlist, &conditions);
        if allow_failure {
            let result = result.unwrap().unwrap();
            assert_eq!(result.failed_legs, vec![&env, 0u32]);
        } else {
            assert_eq!(result, Err(Ok(Error::SubCallFailed)));
        }
        assert_eq!(token_client.balance(&victim), 10_000);
        assert_eq!(token_client.balance(&thief), 0);
    }
}

#[test]
fn test_partial_failure_rolls_back_every_leg_by_default() {
    let env = Env::default();
    env.mock_all_auths();
    let executor = env.register_contract(None, BundleExecutor);
    let counter = env.register_contract(None, counter_contract::Counter);
    let caller = Address::generate(&env);
    let client = BundleExecutorClient::new(&env, &executor);

    let calls = vec![
        &env,
        leg(&env, &counter, "increment"),
        leg(&env, &counter, "fail"),
        leg(&env, &counter, "increment"),
    ];
    let allowlist = targets(&env, &[(&counter, "increment"), (&counter, "fail")]);
    let result = client.try_execute(&caller, &calls, &allowlist, &vec![&env]);
    assert_eq!(result, Err(Ok(Error::SubCallFailed)));
    // The first leg's increment was rolled back with the rest.
    assert_eq!(counter_contract::CounterClient::new(&env, &counter).get(), 0);
}

#[test]
fn test_opted_out_leg_failure_is_isolated_and_reported() {
    let env = Env::default();
    env.mock_all_auths();
    let executor = env.register_contract(None, BundleExecutor);
    let counter = env.register_contract(None, counter_contract::Counter);
    let caller = Address::generate(&env);
    let client = BundleExecutorClient::new(&env, &executor);

    let mut optional = leg(&env, &counter, "fail");
    optional.allow_failure = true;
    let calls = vec![
        &env,
        leg(&env, &counter, "increment"),
        optional,
        leg(&env, &counter, "increment"),
    ];
    let allowlist = targets(&env, &[(&counter, "increment"), (&counter, "fail")]);
    let result = client.execute(&caller, &calls, &allowlist, &vec![&env]);
    assert_eq!(result.failed_legs, vec![&env, 1u32]);
    assert_eq!(counter_contract::CounterClient::new(&env, &counter).get(), 2);
}

fn transfer_leg(
    env: &Env,
    token: &Address,
    from: &Address,
    to: &Address,
    amount: i128,
    cap: i128,
) -> Call {
    Call {
        contract: token.clone(),
        function: Symbol::new(env, "transfer"),
        args: vec![
            env,
            from.clone().into_val(env),
            to.clone().into_val(env),
            amount.into_val(env),
        ],
        allow_failure: false,
        value_cap: cap,
    }
}

#[test]
fn test_asset_moving_legs_are_value_capped() {
    let env = Env::default();
    env.mock_all_auths();
    let executor = env.register_contract(None, BundleExecutor);
    let caller = Address::generate(&env);
    let payee = Address::generate(&env);
    let token = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    StellarAssetClient::new(&env, &token).mint(&caller, &10_000);
    let token_client = TokenClient::new(&env, &token);
    let client = BundleExecutorClient::new(&env, &executor);
    let allowlist = allow(&env, &token, "transfer");

    // Missing cap on an asset-moving leg.
    let calls = vec![&env, transfer_leg(&env, &token, &caller, &payee, 100, 0)];
    assert_eq!(
        client.try_execute(&caller, &calls, &allowlist, &vec![&env]),
        Err(Ok(Error::InvalidValueCap))
    );

    // Amount above the signed cap.
    let calls = vec![&env, transfer_leg(&env, &token, &caller, &payee, 600, 500)];
    assert_eq!(
        client.try_execute(&caller, &calls, &allowlist, &vec![&env]),
        Err(Ok(Error::ValueCapExceeded))
    );

    // Within the cap succeeds.
    let calls = vec![&env, transfer_leg(&env, &token, &caller, &payee, 500, 500)];
    client.execute(&caller, &calls, &allowlist, &vec![&env]);
    assert_eq!(token_client.balance(&payee), 500);
    assert_eq!(token_client.balance(&caller), 9_500);

    // A cap on a leg that moves nothing is refused, so caps cannot be padded.
    let counter = env.register_contract(None, counter_contract::Counter);
    let mut capped = leg(&env, &counter, "increment");
    capped.value_cap = 1;
    assert_eq!(
        client.try_execute(
            &caller,
            &vec![&env, capped],
            &allow(&env, &counter, "increment"),
            &vec![&env]
        ),
        Err(Ok(Error::InvalidValueCap))
    );
}
