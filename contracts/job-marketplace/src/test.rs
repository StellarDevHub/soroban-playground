#![cfg(test)]

use super::*;
use soroban_sdk::{testutils::{Address as _, Ledger as _}, token::{Client as TokenClient, StellarAssetClient}, Address, Env};

fn setup(env: &Env) -> (JobMarketplaceClient<'_>, Address, Address, Address, TokenClient<'_>) {
    env.mock_all_auths();
    let contract_id = env.register_contract(None, JobMarketplace);
    let client = JobMarketplaceClient::new(env, &contract_id);
    let token_admin = Address::generate(env);
    let token_id = env.register_stellar_asset_contract_v2(token_admin.clone()).address();
    let token = TokenClient::new(env, &token_id);
    let token_sac = StellarAssetClient::new(env, &token_id);
    let client_addr = Address::generate(env);
    let freelancer = Address::generate(env);
    token_sac.mint(&client_addr, &1000);
    token_sac.mint(&freelancer, &1000);
    (client, client_addr, freelancer, token_id, token)
}

#[test]
fn timeout_release_protects_freelancer_from_client_stall() {
    let env = Env::default();
    let (client, client_addr, freelancer, token_id, token) = setup(&env);
    let job_id = client.create_job(&client_addr, &token_id, &100i128, &1u32, &10u64, &20i128, &5i128, &5u64, &5u64);
    client.accept_job(&freelancer, &job_id);
    client.submit_milestone(&freelancer, &job_id, &99u64);
    env.ledger().with_mut(|l| l.timestamp = 20);
    client.timeout_release(&freelancer, &job_id);
    // Freelancer receives escrow payout + own submission bond back + forfeited client bond.
    assert!(token.balance(&freelancer) > 1000);
}

#[test]
fn timeout_refund_protects_client_from_freelancer_inaction() {
    let env = Env::default();
    let (client, client_addr, freelancer, token_id, token) = setup(&env);
    let _job_id = client.create_job(&client_addr, &token_id, &100i128, &1u32, &10u64, &20i128, &5i128, &5u64, &5u64);
    client.accept_job(&freelancer, &_job_id);
    env.ledger().with_mut(|l| l.timestamp = 20);
    client.timeout_refund(&client_addr, &_job_id);
    // Client receives escrow refund + forfeited freelancer bond.
    assert!(token.balance(&client_addr) > 900);
    assert!(token.balance(&freelancer) < 1000);
}
