#![cfg_attr(not(test), no_std)]

use soroban_sdk::{contract, contractimpl, contracttype, symbol_short, Address, Env, Vec};

pub const BPS_SCALE: i128 = 10_000;
pub const PRICE_SCALE: i128 = 10_000; // 10_000 = 1.0000
pub const DEFAULT_MIN_INCENTIVE_BPS: u32 = 100; // 1%
pub const DEFAULT_MAX_INCENTIVE_BPS: u32 = 1_000; // 10%
pub const DEFAULT_CONFIRMATION_LEDGERS: u32 = 3;
const MAX_PRICE_HISTORY: u32 = 64;

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vault {
    pub owner: Address,
    pub collateral: i128,
    pub debt: i128,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiquidationConfig {
    pub soft_mcr_bps: u32,
    pub hard_mcr_bps: u32,
    pub min_incentive_bps: u32,
    pub max_incentive_bps: u32,
    pub confirmation_ledgers: u32,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PriceObservation {
    pub ledger: u32,
    pub price: i128,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiquidationResult {
    pub vault_id: u64,
    pub incentive_bps: u32,
    pub collateral_seized: i128,
    pub debt_cleared: i128,
    pub buffer_used: i128,
    pub socialized_bad_debt: i128,
    pub uncovered_bad_debt: i128,
}

#[contracttype]
pub enum DataKey {
    Vault(u64),
    UnderwaterSince(u64),
    NextVaultId,
    MCR, // minimum collateral ratio (basis points, e.g. 15000 = 150%)
    StabilityFeeBps,
    Treasury,
    LiquidationConfig,
    Price,
    PriceHistory,
    BadDebtBuffer,
    TotalSocializedBadDebt,
    TotalUncoveredBadDebt,
}

#[contract]
pub struct StablecoinCdp;

impl StablecoinCdp {
    fn get_config(env: &Env) -> LiquidationConfig {
        if let Some(cfg) = env.storage().instance().get(&DataKey::LiquidationConfig) {
            return cfg;
        }
        let mcr: u32 = env.storage().instance().get(&DataKey::MCR).unwrap_or(15_000);
        let hard_mcr = if mcr > 12_000 {
            mcr - 3_000
        } else {
            10_500.min(mcr)
        };
        LiquidationConfig {
            soft_mcr_bps: mcr,
            hard_mcr_bps: hard_mcr,
            min_incentive_bps: DEFAULT_MIN_INCENTIVE_BPS,
            max_incentive_bps: DEFAULT_MAX_INCENTIVE_BPS,
            confirmation_ledgers: DEFAULT_CONFIRMATION_LEDGERS,
        }
    }

    fn get_price_internal(env: &Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Price)
            .unwrap_or(PRICE_SCALE)
    }

    fn collateral_value_at_price(collateral: i128, price: i128) -> i128 {
        (collateral * price) / PRICE_SCALE
    }

    /// Returns collateral ratio in basis points, or i128::MAX if debt == 0.
    fn collateral_ratio_bps(collateral: i128, debt: i128, price: i128) -> i128 {
        if debt <= 0 {
            return i128::MAX;
        }
        let val = Self::collateral_value_at_price(collateral, price);
        (val * BPS_SCALE) / debt
    }

    /// Computes scaled liquidation incentive in bps:
    /// - >= soft_mcr_bps: None (healthy)
    /// - (hard_mcr_bps, soft_mcr_bps): linear interpolation between min_incentive_bps and max_incentive_bps
    /// - <= hard_mcr_bps: max_incentive_bps
    fn compute_incentive_bps(cr_bps: i128, cfg: &LiquidationConfig) -> Option<u32> {
        let soft = cfg.soft_mcr_bps as i128;
        let hard = cfg.hard_mcr_bps as i128;
        if cr_bps >= soft {
            return None;
        }
        if cr_bps <= hard || soft <= hard {
            return Some(cfg.max_incentive_bps);
        }
        let band = soft - hard;
        let depth = soft - cr_bps;
        let span = (cfg.max_incentive_bps - cfg.min_incentive_bps) as i128;
        let scaled = cfg.min_incentive_bps as i128 + (depth * span) / band;
        Some(scaled as u32)
    }

    fn record_price_observation(env: &Env, price: i128) {
        let ledger = env.ledger().sequence();
        let mut history: Vec<PriceObservation> = env
            .storage()
            .instance()
            .get(&DataKey::PriceHistory)
            .unwrap_or_else(|| Vec::new(env));
        history.push_back(PriceObservation { ledger, price });
        if history.len() > MAX_PRICE_HISTORY {
            history.pop_front();
        }
        env.storage().instance().set(&DataKey::PriceHistory, &history);
    }

    fn verify_confirmation_window(env: &Env, vault_id: u64, v: &Vault, cfg: &LiquidationConfig) {
        if cfg.confirmation_ledgers == 0 {
            return;
        }
        let now = env.ledger().sequence();
        let since: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::UnderwaterSince(vault_id))
            .unwrap_or_else(|| panic!("vault not flagged underwater"));

        if now < since || now - since < cfg.confirmation_ledgers {
            panic!("confirmation window not elapsed");
        }

        // Ensure no price observation within [since, now] restored the vault to health.
        let history: Vec<PriceObservation> = env
            .storage()
            .instance()
            .get(&DataKey::PriceHistory)
            .unwrap_or_else(|| Vec::new(env));
        let soft = cfg.soft_mcr_bps as i128;
        for obs in history.iter() {
            if obs.ledger >= since && obs.ledger <= now {
                let cr = Self::collateral_ratio_bps(v.collateral, v.debt, obs.price);
                if cr >= soft {
                    env.storage()
                        .persistent()
                        .remove(&DataKey::UnderwaterSince(vault_id));
                    panic!("confirmation window reset by price recovery");
                }
            }
        }
    }

    fn execute_liquidation(
        env: &Env,
        vault_id: u64,
        recovery_override: Option<i128>,
    ) -> LiquidationResult {
        let v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        let cfg = Self::get_config(env);
        let price = Self::get_price_internal(env);
        let cr_bps = Self::collateral_ratio_bps(v.collateral, v.debt, price);

        let incentive_bps =
            Self::compute_incentive_bps(cr_bps, &cfg).expect("not liquidatable");

        Self::verify_confirmation_window(env, vault_id, &v, &cfg);

        let collateral_val = Self::collateral_value_at_price(v.collateral, price);
        let recovery = match recovery_override {
            Some(r) => {
                if r < 0 {
                    panic!("invalid recovery");
                }
                r
            }
            None => (collateral_val * (BPS_SCALE - incentive_bps as i128)) / BPS_SCALE,
        };

        let debt_to_clear = v.debt;
        let collateral_seized = v.collateral;

        // Remove liquidated vault and its underwater marker before socializing any shortfall.
        env.storage().persistent().remove(&DataKey::Vault(vault_id));
        env.storage()
            .persistent()
            .remove(&DataKey::UnderwaterSince(vault_id));

        let mut buffer_used: i128 = 0;
        let mut socialized_bad_debt: i128 = 0;
        let mut uncovered_bad_debt: i128 = 0;

        if recovery < debt_to_clear {
            let shortfall = debt_to_clear - recovery;
            let mut buffer: i128 = env
                .storage()
                .instance()
                .get(&DataKey::BadDebtBuffer)
                .unwrap_or(0);

            buffer_used = shortfall.min(buffer);
            if buffer_used > 0 {
                buffer -= buffer_used;
                env.storage().instance().set(&DataKey::BadDebtBuffer, &buffer);
                env.events().publish(
                    (symbol_short!("cdp"), symbol_short!("buf_used")),
                    (vault_id, buffer_used, buffer),
                );
            }

            let residual = shortfall - buffer_used;
            if residual > 0 {
                let next_id: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::NextVaultId)
                    .unwrap_or(0);

                let mut active_ids: Vec<u64> = Vec::new(env);
                let mut total_remaining_debt: i128 = 0;
                for id in 0..next_id {
                    if let Some(other) = env.storage().persistent().get::<_, Vault>(&DataKey::Vault(id)) {
                        if other.debt > 0 {
                            total_remaining_debt += other.debt;
                            active_ids.push_back(id);
                        }
                    }
                }

                if total_remaining_debt > 0 {
                    let mut distributed: i128 = 0;
                    let count = active_ids.len();
                    for idx in 0..count {
                        let target_id = active_ids.get(idx).unwrap();
                        let mut target: Vault = env
                            .storage()
                            .persistent()
                            .get(&DataKey::Vault(target_id))
                            .unwrap();
                        let share = if idx + 1 == count {
                            residual - distributed
                        } else {
                            (residual * target.debt) / total_remaining_debt
                        };
                        distributed += share;
                        target.debt += share;
                        env.storage()
                            .persistent()
                            .set(&DataKey::Vault(target_id), &target);
                    }
                    socialized_bad_debt = residual;
                    let prev_socialized: i128 = env
                        .storage()
                        .instance()
                        .get(&DataKey::TotalSocializedBadDebt)
                        .unwrap_or(0);
                    env.storage().instance().set(
                        &DataKey::TotalSocializedBadDebt,
                        &(prev_socialized + residual),
                    );
                    env.events().publish(
                        (symbol_short!("cdp"), symbol_short!("socializ")),
                        (vault_id, residual, total_remaining_debt),
                    );
                } else {
                    uncovered_bad_debt = residual;
                    let prev_uncovered: i128 = env
                        .storage()
                        .instance()
                        .get(&DataKey::TotalUncoveredBadDebt)
                        .unwrap_or(0);
                    env.storage().instance().set(
                        &DataKey::TotalUncoveredBadDebt,
                        &(prev_uncovered + residual),
                    );
                    env.events().publish(
                        (symbol_short!("cdp"), symbol_short!("uncovrd")),
                        (vault_id, residual),
                    );
                }
            }
        }

        env.events().publish(
            (symbol_short!("cdp"), symbol_short!("liq")),
            (vault_id, incentive_bps, debt_to_clear, buffer_used, socialized_bad_debt),
        );

        LiquidationResult {
            vault_id,
            incentive_bps,
            collateral_seized,
            debt_cleared: debt_to_clear,
            buffer_used,
            socialized_bad_debt,
            uncovered_bad_debt,
        }
    }
}

#[contractimpl]
impl StablecoinCdp {
    pub fn initialize(env: Env, mcr_bps: u32, stability_fee_bps: u32) {
        env.storage().instance().set(&DataKey::NextVaultId, &0u64);
        env.storage().instance().set(&DataKey::MCR, &mcr_bps);
        env.storage()
            .instance()
            .set(&DataKey::StabilityFeeBps, &stability_fee_bps);
        env.storage().instance().set(&DataKey::Price, &PRICE_SCALE);
        env.storage().instance().set(&DataKey::BadDebtBuffer, &0i128);
        env.storage()
            .instance()
            .set(&DataKey::TotalSocializedBadDebt, &0i128);
        env.storage()
            .instance()
            .set(&DataKey::TotalUncoveredBadDebt, &0i128);

        let hard_mcr = if mcr_bps > 12_000 {
            mcr_bps - 3_000
        } else {
            10_500.min(mcr_bps)
        };
        let cfg = LiquidationConfig {
            soft_mcr_bps: mcr_bps,
            hard_mcr_bps: hard_mcr,
            min_incentive_bps: DEFAULT_MIN_INCENTIVE_BPS,
            max_incentive_bps: DEFAULT_MAX_INCENTIVE_BPS,
            confirmation_ledgers: DEFAULT_CONFIRMATION_LEDGERS,
        };
        env.storage()
            .instance()
            .set(&DataKey::LiquidationConfig, &cfg);
        Self::record_price_observation(&env, PRICE_SCALE);
    }

    pub fn configure_liquidation(
        env: Env,
        soft_mcr_bps: u32,
        hard_mcr_bps: u32,
        min_incentive_bps: u32,
        max_incentive_bps: u32,
        confirmation_ledgers: u32,
    ) {
        if soft_mcr_bps <= hard_mcr_bps {
            panic!("soft_mcr_bps must exceed hard_mcr_bps");
        }
        if min_incentive_bps > max_incentive_bps || max_incentive_bps >= BPS_SCALE as u32 {
            panic!("invalid incentive bounds");
        }
        let cfg = LiquidationConfig {
            soft_mcr_bps,
            hard_mcr_bps,
            min_incentive_bps,
            max_incentive_bps,
            confirmation_ledgers,
        };
        env.storage().instance().set(&DataKey::MCR, &soft_mcr_bps);
        env.storage()
            .instance()
            .set(&DataKey::LiquidationConfig, &cfg);
    }

    pub fn update_price(env: Env, new_price: i128) {
        if new_price <= 0 {
            panic!("price must be positive");
        }
        env.storage().instance().set(&DataKey::Price, &new_price);
        Self::record_price_observation(&env, new_price);
    }

    pub fn get_price(env: Env) -> i128 {
        Self::get_price_internal(&env)
    }

    pub fn open_vault(env: Env, owner: Address) -> u64 {
        owner.require_auth();
        let id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::NextVaultId)
            .unwrap_or(0);
        env.storage().instance().set(&DataKey::NextVaultId, &(id + 1));
        env.storage().persistent().set(
            &DataKey::Vault(id),
            &Vault {
                owner,
                collateral: 0,
                debt: 0,
            },
        );
        id
    }

    pub fn deposit_collateral(env: Env, vault_id: u64, amount: i128) {
        let mut v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        v.owner.require_auth();
        v.collateral += amount;
        env.storage().persistent().set(&DataKey::Vault(vault_id), &v);
    }

    pub fn mint(env: Env, vault_id: u64, amount: i128) {
        let mut v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        v.owner.require_auth();
        v.debt += amount;
        let cfg = Self::get_config(&env);
        let price = Self::get_price_internal(&env);
        let cr = Self::collateral_ratio_bps(v.collateral, v.debt, price);
        if cr < cfg.soft_mcr_bps as i128 {
            panic!("below MCR");
        }
        env.storage().persistent().set(&DataKey::Vault(vault_id), &v);
    }

    pub fn accrue_stability_fee(env: Env, vault_id: u64) -> i128 {
        let mut v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        let fee_bps: u32 = env
            .storage()
            .instance()
            .get(&DataKey::StabilityFeeBps)
            .unwrap_or(0);
        let fee = (v.debt * fee_bps as i128) / BPS_SCALE;
        if fee > 0 {
            v.debt += fee;
            env.storage().persistent().set(&DataKey::Vault(vault_id), &v);

            let mut buffer: i128 = env
                .storage()
                .instance()
                .get(&DataKey::BadDebtBuffer)
                .unwrap_or(0);
            buffer += fee;
            env.storage().instance().set(&DataKey::BadDebtBuffer, &buffer);

            env.events().publish(
                (symbol_short!("cdp"), symbol_short!("fee_buf")),
                (vault_id, fee, buffer),
            );
        }
        fee
    }

    pub fn repay(env: Env, vault_id: u64, amount: i128) {
        let mut v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        v.owner.require_auth();
        v.debt -= amount;
        if v.debt < 0 {
            v.debt = 0;
        }
        env.storage().persistent().set(&DataKey::Vault(vault_id), &v);
    }

    pub fn withdraw_collateral(env: Env, vault_id: u64, amount: i128) {
        let mut v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        v.owner.require_auth();
        v.collateral -= amount;
        let cfg = Self::get_config(&env);
        let price = Self::get_price_internal(&env);
        let cr = Self::collateral_ratio_bps(v.collateral, v.debt, price);
        if cr < cfg.soft_mcr_bps as i128 {
            panic!("below MCR");
        }
        env.storage().persistent().set(&DataKey::Vault(vault_id), &v);
    }

    /// Flags a vault as underwater at the current ledger to start the confirmation window.
    /// Clears the flag if the vault is currently healthy.
    pub fn flag_underwater(env: Env, vault_id: u64) -> bool {
        let v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        let cfg = Self::get_config(&env);
        let price = Self::get_price_internal(&env);
        let cr = Self::collateral_ratio_bps(v.collateral, v.debt, price);
        if cr < cfg.soft_mcr_bps as i128 {
            if !env
                .storage()
                .persistent()
                .has(&DataKey::UnderwaterSince(vault_id))
            {
                let now = env.ledger().sequence();
                env.storage()
                    .persistent()
                    .set(&DataKey::UnderwaterSince(vault_id), &now);
            }
            true
        } else {
            env.storage()
                .persistent()
                .remove(&DataKey::UnderwaterSince(vault_id));
            false
        }
    }

    pub fn get_liquidation_incentive_bps(env: Env, vault_id: u64) -> u32 {
        let v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        let cfg = Self::get_config(&env);
        let price = Self::get_price_internal(&env);
        let cr = Self::collateral_ratio_bps(v.collateral, v.debt, price);
        Self::compute_incentive_bps(cr, &cfg).unwrap_or(0)
    }

    pub fn liquidate(env: Env, vault_id: u64) -> LiquidationResult {
        Self::execute_liquidation(&env, vault_id, None)
    }

    pub fn liquidate_with_recovery(
        env: Env,
        vault_id: u64,
        auction_recovery: i128,
    ) -> LiquidationResult {
        Self::execute_liquidation(&env, vault_id, Some(auction_recovery))
    }

    pub fn redeem(env: Env, vault_id: u64, amount: i128) {
        let mut v: Vault = env
            .storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap();
        v.debt -= amount;
        if v.debt < 0 {
            v.debt = 0;
        }
        // release collateral worth amount (1:1)
        v.collateral -= amount;
        if v.collateral < 0 {
            v.collateral = 0;
        }
        env.storage().persistent().set(&DataKey::Vault(vault_id), &v);
    }

    pub fn get_vault(env: Env, vault_id: u64) -> Vault {
        env.storage()
            .persistent()
            .get(&DataKey::Vault(vault_id))
            .unwrap()
    }

    pub fn get_bad_debt_buffer(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::BadDebtBuffer)
            .unwrap_or(0)
    }

    pub fn get_total_socialized_bad_debt(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::TotalSocializedBadDebt)
            .unwrap_or(0)
    }

    pub fn get_total_uncovered_bad_debt(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::TotalUncoveredBadDebt)
            .unwrap_or(0)
    }

    pub fn get_aggregate_debt(env: Env) -> i128 {
        let next_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::NextVaultId)
            .unwrap_or(0);
        let mut total: i128 = 0;
        for id in 0..next_id {
            if let Some(v) = env.storage().persistent().get::<_, Vault>(&DataKey::Vault(id)) {
                total += v.debt;
            }
        }
        total
    }

    pub fn get_aggregate_collateral_value(env: Env) -> i128 {
        let next_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::NextVaultId)
            .unwrap_or(0);
        let price = Self::get_price_internal(&env);
        let mut total: i128 = 0;
        for id in 0..next_id {
            if let Some(v) = env.storage().persistent().get::<_, Vault>(&DataKey::Vault(id)) {
                total += Self::collateral_value_at_price(v.collateral, price);
            }
        }
        total
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use soroban_sdk::testutils::{Address as _, Events, Ledger};

    fn setup() -> (Env, StablecoinCdpClient<'static>) {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(StablecoinCdp, ());
        let client = StablecoinCdpClient::new(&env, &contract_id);
        client.initialize(&15_000, &200); // 150% soft MCR, 120% hard MCR, 2% stability fee
        (env, client)
    }

    #[test]
    fn open_and_mint() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(StablecoinCdp, ());
        let client = StablecoinCdpClient::new(&env, &contract_id);
        client.initialize(&15000, &100);
        let owner = Address::generate(&env);
        let id = client.open_vault(&owner);
        client.deposit_collateral(&id, &1000);
        client.mint(&id, &500);
        let v = client.get_vault(&id);
        assert_eq!(v.debt, 500);
    }

    #[test]
    fn two_threshold_incentive_scales_linearly() {
        let (env, client) = setup();
        // soft = 15000 (150%), hard = 12000 (120%), min = 100 (1%), max = 1000 (10%)
        let owner = Address::generate(&env);
        let id = client.open_vault(&owner);
        client.deposit_collateral(&id, &1_500);
        client.mint(&id, &1_000); // CR = 150%

        // Healthy at 150% -> 0 incentive
        assert_eq!(client.get_liquidation_incentive_bps(&id), 0);

        // Drop price to 0.90 -> collateral value = 1350 -> CR = 135% (midpoint of 150% and 120%)
        // Expected incentive = 100 + (1500 / 3000) * 900 = 550 bps
        client.update_price(&9_000);
        assert_eq!(client.get_liquidation_incentive_bps(&id), 550);

        // Drop price to 0.80 -> collateral value = 1200 -> CR = 120% (hard line)
        // Expected incentive = 1000 bps (max)
        client.update_price(&8_000);
        assert_eq!(client.get_liquidation_incentive_bps(&id), 1_000);

        // Below hard line (0.70 -> CR = 105%) stays capped at max_incentive_bps
        client.update_price(&7_000);
        assert_eq!(client.get_liquidation_incentive_bps(&id), 1_000);
    }

    #[test]
    #[should_panic(expected = "confirmation window not elapsed")]
    fn single_print_noise_cannot_liquidate_immediately() {
        let (env, client) = setup();
        let owner = Address::generate(&env);
        let id = client.open_vault(&owner);
        client.deposit_collateral(&id, &1_500);
        client.mint(&id, &1_000);

        env.ledger().with_mut(|li| li.sequence_number = 10);
        client.update_price(&8_500); // CR = 127.5% < 150%
        assert!(client.flag_underwater(&id));

        // Only 1 ledger elapsed (requires 3)
        env.ledger().with_mut(|li| li.sequence_number = 11);
        client.liquidate(&id);
    }

    #[test]
    #[should_panic(expected = "confirmation window reset by price recovery")]
    fn oracle_oscillation_resets_confirmation_window() {
        let (env, client) = setup();
        let owner = Address::generate(&env);
        let id = client.open_vault(&owner);
        client.deposit_collateral(&id, &1_500);
        client.mint(&id, &1_000);

        env.ledger().with_mut(|li| li.sequence_number = 10);
        client.update_price(&8_500);
        assert!(client.flag_underwater(&id));

        // Price bounces back to healthy at ledger 11
        env.ledger().with_mut(|li| li.sequence_number = 11);
        client.update_price(&10_500);

        // Drops again at ledger 13
        env.ledger().with_mut(|li| li.sequence_number = 13);
        client.update_price(&8_500);

        // Attempting liquidation must fail because recovery broke the window
        client.liquidate(&id);
    }

    #[test]
    fn bad_debt_buffer_absorbs_first_then_socializes_pro_rata() {
        let (env, client) = setup();
        client.configure_liquidation(&15_000, &12_000, &100, &1_000, &3);

        let u1 = Address::generate(&env);
        let u2 = Address::generate(&env);
        let u3 = Address::generate(&env);

        // Vault 0: will be liquidated with bad debt
        let v0 = client.open_vault(&u1);
        client.deposit_collateral(&v0, &1_500);
        client.mint(&v0, &1_000);

        // Vault 1: healthy holder with 1_000 debt (1/3 of remaining debt)
        let v1 = client.open_vault(&u2);
        client.deposit_collateral(&v1, &5_000);
        client.mint(&v1, &1_000);

        // Vault 2: healthy holder with 2_000 debt (2/3 of remaining debt)
        let v2 = client.open_vault(&u3);
        client.deposit_collateral(&v2, &10_000);
        client.mint(&v2, &2_000);

        // Accrue 2% stability fee on v1 (+20) and v2 (+40) -> buffer = 60
        assert_eq!(client.accrue_stability_fee(&v1), 20);
        assert_eq!(client.accrue_stability_fee(&v2), 40);
        assert_eq!(client.get_bad_debt_buffer(), 60);

        // Price crashes so v0 is underwater; wait confirmation window (3 ledgers)
        env.ledger().with_mut(|li| li.sequence_number = 20);
        client.update_price(&6_000); // v0 collateral value = 900 < 1000 debt
        assert!(client.flag_underwater(&v0));

        env.ledger().with_mut(|li| li.sequence_number = 23);
        // Auction recovers 700 on 1000 debt -> shortfall = 300.
        // Buffer covers 60; residual 240 is socialized pro-rata across v1 (1020) and v2 (2040).
        let res = client.liquidate_with_recovery(&v0, &700);
        // Explicit accounting events were emitted by liquidation (buffer_used, socialized, liq)
        assert!(env.events().all().len() >= 3);
        assert_eq!(res.buffer_used, 60);
        assert_eq!(res.socialized_bad_debt, 240);
        assert_eq!(res.uncovered_bad_debt, 0);
        assert_eq!(client.get_bad_debt_buffer(), 0);
        assert_eq!(client.get_total_socialized_bad_debt(), 240);

        // v1 has 1/3 of remaining debt (1020 / 3060) -> +80 => 1100
        // v2 has 2/3 of remaining debt (2040 / 3060) -> +160 => 2200
        assert_eq!(client.get_vault(&v1).debt, 1_100);
        assert_eq!(client.get_vault(&v2).debt, 2_200);
    }

    #[test]
    fn invariant_aggregate_debt_never_exceeds_hard_line_collateral() {
        let (env, client) = setup();
        client.configure_liquidation(&15_000, &12_000, &100, &1_000, &2);

        let a = Address::generate(&env);
        let b = Address::generate(&env);
        let c = Address::generate(&env);

        let v0 = client.open_vault(&a);
        client.deposit_collateral(&v0, &1_500);
        client.mint(&v0, &1_000);

        let v1 = client.open_vault(&b);
        client.deposit_collateral(&v1, &6_000);
        client.mint(&v1, &2_000);

        let v2 = client.open_vault(&c);
        client.deposit_collateral(&v2, &9_000);
        client.mint(&v2, &3_000);

        // Fund buffer via stability fees
        client.accrue_stability_fee(&v0);
        client.accrue_stability_fee(&v1);
        client.accrue_stability_fee(&v2);

        // Simulate price drop to hard line for v0
        env.ledger().with_mut(|li| li.sequence_number = 5);
        client.update_price(&7_500); // v0 value = 1125 (< 120% hard line), v1 = 4500, v2 = 6750
        assert!(client.flag_underwater(&v0));

        env.ledger().with_mut(|li| li.sequence_number = 7);
        let res = client.liquidate(&v0);

        // Invariant: aggregate remaining debt <= aggregate collateral value + buffer
        // (and after socialization, all bad debt is accounted for with zero uncovered loss)
        let agg_debt = client.get_aggregate_debt();
        let agg_col_val = client.get_aggregate_collateral_value();
        let buffer = client.get_bad_debt_buffer();
        let uncovered = client.get_total_uncovered_bad_debt();

        assert_eq!(uncovered, 0);
        assert!(
            agg_debt <= agg_col_val + buffer,
            "invariant violated: agg_debt={} > agg_col_val={} + buffer={}",
            agg_debt,
            agg_col_val,
            buffer
        );
        // Also verify collateralization at the hard line (120%): agg_col_val * 10000 >= agg_debt * 12000
        assert!(
            agg_col_val * BPS_SCALE >= agg_debt * 12_000,
            "system below hard line: agg_col_val={} agg_debt={} socialized={}",
            agg_col_val,
            agg_debt,
            res.socialized_bad_debt
        );
    }
}
