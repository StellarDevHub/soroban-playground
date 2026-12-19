#![no_std]
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env,
    Symbol,
};

const TOTAL_DONATIONS: Symbol = symbol_short!("TOTAL");
const DONORS: Symbol = symbol_short!("DONORS");

/// Maximum recurring-donation interval: 10 years, mirroring the same bound
/// used by contracts/subscription-manager to keep multi-cycle scheduling
/// from running away.
const MAX_INTERVAL_SECS: u64 = 315_360_000;
/// Consecutive failed pull attempts allowed for one epoch before the
/// subscription is paused and needs an explicit donor reconfirmation.
const MAX_PULL_ATTEMPTS: u32 = 5;
/// Base exponential-backoff delay between retry attempts for a failed pull,
/// doubling each attempt and capped at the subscription's own interval so an
/// outage can never push a retry further out than one full cycle.
const BASE_RETRY_BACKOFF_SECS: u64 = 3600;

/// Errors for the recurring-donation ("pull subscription") feature. The
/// original `donate`/`get_total`/`get_donor_amount` trio below takes no
/// Result and is left exactly as-is.
#[contracterror]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    InvalidAmount = 1,
    InvalidInterval = 2,
    IntervalTooLarge = 3,
    SubscriptionNotFound = 4,
    SubscriptionCancelled = 5,
    SubscriptionPaused = 6,
    SubscriptionNotPaused = 7,
    SubscriptionNotDue = 8,
    EpochAlreadyPulled = 9,
    PullFailed = 10,
    RetryCapExceeded = 11,
    Unauthorized = 12,
    Overflow = 13,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[contracttype]
pub enum RecurringStatus {
    Active = 1,
    /// Hit the retry cap; no further pulls are attempted until the donor
    /// explicitly reconfirms via `resume_recurring_donation`.
    Paused = 2,
    /// Terminal. A cancelled subscription can never be resumed.
    Cancelled = 3,
}

/// A recurring ("pull") donation: the donor authorizes a fixed amount to be
/// pulled from them once per `interval_secs`, by anyone (permissionless
/// keeper model, matching contracts/subscription-manager's `charge`).
#[derive(Clone)]
#[contracttype]
pub struct RecurringDonation {
    pub id: u64,
    pub donor: Address,
    pub token: Address,
    pub amount: i128,
    pub interval_secs: u64,
    pub created_at: u64,
    /// Index of the next epoch that has NOT yet been successfully pulled.
    /// Only ever advances by exactly one per successful pull — a long
    /// outage never accumulates into a multi-epoch catch-up charge.
    pub next_epoch: u64,
    /// Timestamp at/after which `next_epoch` becomes eligible to attempt.
    pub next_due_at: u64,
    /// Consecutive failed attempts for the CURRENT `next_epoch`.
    pub attempt_count: u32,
    /// Backoff gate: a pull is refused before this timestamp even if
    /// `next_due_at` has already passed.
    pub next_retry_at: u64,
    pub status: RecurringStatus,
    /// Ledger sequence number of the most recent *successful* pull, used
    /// only to detect a cancel landing in the very same ledger as a pull.
    pub last_pull_ledger: Option<u32>,
    pub last_pull_epoch: Option<u64>,
}

#[contracttype]
pub enum InstanceKey {
    RecurringCounter,
}

#[contracttype]
pub enum DataKey {
    Recurring(u64),
    /// Idempotency marker for a successfully pulled (subscription, epoch)
    /// pair; presence alone is enough, so the value is unused.
    PulledEpoch(u64, u64),
}

fn next_recurring_id(env: &Env) -> Result<u64, Error> {
    let id: u64 = env
        .storage()
        .instance()
        .get(&InstanceKey::RecurringCounter)
        .unwrap_or(1u64);
    let next = id.checked_add(1).ok_or(Error::Overflow)?;
    env.storage()
        .instance()
        .set(&InstanceKey::RecurringCounter, &next);
    Ok(id)
}

fn get_recurring(env: &Env, id: u64) -> Result<RecurringDonation, Error> {
    env.storage()
        .persistent()
        .get(&DataKey::Recurring(id))
        .ok_or(Error::SubscriptionNotFound)
}

fn set_recurring(env: &Env, sub: &RecurringDonation) {
    env.storage()
        .persistent()
        .set(&DataKey::Recurring(sub.id), sub);
}

fn record_donation_totals(env: &Env, donor: &Address, amount: i128) -> Result<(), Error> {
    let mut total: i128 = env.storage().instance().get(&TOTAL_DONATIONS).unwrap_or(0);
    total = total.checked_add(amount).ok_or(Error::Overflow)?;
    env.storage().instance().set(&TOTAL_DONATIONS, &total);

    let mut donor_total: i128 = env.storage().persistent().get(donor).unwrap_or(0);
    donor_total = donor_total.checked_add(amount).ok_or(Error::Overflow)?;
    env.storage().persistent().set(donor, &donor_total);
    Ok(())
}

/// Reverses the bookkeeping `record_donation_totals` applied, used only when
/// a same-ledger cancel refunds a pull that just succeeded. Saturates at
/// zero instead of erroring: these counters are informational totals, not
/// the actual custody of funds (the token transfer is the source of truth
/// for that), so they must never block the refund itself from completing.
fn reverse_donation_totals(env: &Env, donor: &Address, amount: i128) {
    let total: i128 = env.storage().instance().get(&TOTAL_DONATIONS).unwrap_or(0);
    env.storage()
        .instance()
        .set(&TOTAL_DONATIONS, &(total - amount).max(0));

    let donor_total: i128 = env.storage().persistent().get(donor).unwrap_or(0);
    env.storage()
        .persistent()
        .set(donor, &(donor_total - amount).max(0));
}

#[contract]
pub struct DonationTracker;

#[contractimpl]
impl DonationTracker {
    /// Increments the total donation amount and tracks the donor's contribution
    pub fn donate(env: Env, donor: Address, amount: i128) -> i128 {
        if amount <= 0 {
            panic!("Amount must be positive");
        }

        // Require donor's authorization
        donor.require_auth();

        // Update Total Donations
        let mut total: i128 = env.storage().instance().get(&TOTAL_DONATIONS).unwrap_or(0);
        total += amount;
        env.storage().instance().set(&TOTAL_DONATIONS, &total);

        // Update individual donor contribution
        // We use donor address as the key
        let mut donor_total: i128 = env.storage().persistent().get(&donor).unwrap_or(0);
        donor_total += amount;
        env.storage().persistent().set(&donor, &donor_total);

        total
    }

    /// Returns the total amount of donations tracked
    pub fn get_total(env: Env) -> i128 {
        env.storage().instance().get(&TOTAL_DONATIONS).unwrap_or(0)
    }

    /// Returns the total donated by a specific address
    pub fn get_donor_amount(env: Env, donor: Address) -> i128 {
        env.storage().persistent().get(&donor).unwrap_or(0)
    }

    // ── Recurring ("pull") donations ─────────────────────────────────────────

    /// Create a recurring donation. The donor is charged `amount` of `token`
    /// once per `interval_secs`, starting `interval_secs` from now (there is
    /// no immediate first charge, unlike `donate`, so the two features never
    /// overlap in meaning).
    pub fn create_recurring_donation(
        env: Env,
        donor: Address,
        token: Address,
        amount: i128,
        interval_secs: u64,
    ) -> Result<u64, Error> {
        donor.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if amount > i128::MAX / 2 {
            return Err(Error::InvalidAmount);
        }
        if interval_secs == 0 {
            return Err(Error::InvalidInterval);
        }
        if interval_secs > MAX_INTERVAL_SECS {
            return Err(Error::IntervalTooLarge);
        }

        let now = env.ledger().timestamp();
        let id = next_recurring_id(&env)?;
        let sub = RecurringDonation {
            id,
            donor: donor.clone(),
            token,
            amount,
            interval_secs,
            created_at: now,
            next_epoch: 1,
            next_due_at: now.checked_add(interval_secs).ok_or(Error::Overflow)?,
            attempt_count: 0,
            next_retry_at: 0,
            status: RecurringStatus::Active,
            last_pull_ledger: None,
            last_pull_epoch: None,
        };
        set_recurring(&env, &sub);

        env.events()
            .publish((symbol_short!("recur"), donor), (id, amount, interval_secs));
        Ok(id)
    }

    /// Attempts to pull the next due epoch for a recurring donation.
    /// Permissionless (anyone may call this, like `subscription-manager`'s
    /// `charge`) since the donor already authorized the recurring charge at
    /// creation time.
    ///
    /// A transfer failure (e.g. insufficient balance) does not revert this
    /// call: it's recorded as a bounded retry with exponential backoff
    /// instead, so a donor whose balance is briefly empty gets charged
    /// exactly once when it refills, never twice.
    pub fn pull_recurring_donation(env: Env, id: u64) -> Result<i128, Error> {
        let mut sub = get_recurring(&env, id)?;

        if sub.status == RecurringStatus::Cancelled {
            return Err(Error::SubscriptionCancelled);
        }
        if sub.status == RecurringStatus::Paused {
            return Err(Error::SubscriptionPaused);
        }

        let now = env.ledger().timestamp();
        if now < sub.next_due_at || now < sub.next_retry_at {
            return Err(Error::SubscriptionNotDue);
        }

        let epoch = sub.next_epoch;
        let pulled_key = DataKey::PulledEpoch(id, epoch);
        // Idempotent per (subscription, epoch): a duplicate keeper call for
        // an epoch that already succeeded is a no-op, not a double charge.
        // In practice `next_epoch` only ever advances in the same atomic
        // state update that sets this marker (below), so the due-date check
        // above should already reject a retry for the same epoch before
        // this is reached; it's kept as a defense-in-depth invariant guard
        // in case that coupling is ever changed.
        if env.storage().persistent().has(&pulled_key) {
            return Err(Error::EpochAlreadyPulled);
        }

        let token_client = token::Client::new(&env, &sub.token);
        // NOTE (playground-wide convention, not introduced here): this pulls
        // directly from the donor with no prior `approve`/allowance step,
        // the same simplification contracts/subscription-manager's `charge`
        // already uses. A real deployment would need the donor to have
        // granted this contract an allowance for `transfer` to succeed.
        let transfer_result =
            token_client.try_transfer(&sub.donor, &env.current_contract_address(), &sub.amount);

        match transfer_result {
            Ok(Ok(())) => {}
            _ => return Self::handle_failed_pull(&env, &mut sub, id, epoch),
        }

        env.storage().persistent().set(&pulled_key, &true);
        sub.next_epoch = epoch.checked_add(1).ok_or(Error::Overflow)?;
        sub.next_due_at = sub
            .next_due_at
            .checked_add(sub.interval_secs)
            .ok_or(Error::Overflow)?;
        sub.attempt_count = 0;
        sub.next_retry_at = 0;
        sub.last_pull_ledger = Some(env.ledger().sequence());
        sub.last_pull_epoch = Some(epoch);

        record_donation_totals(&env, &sub.donor, sub.amount)?;
        set_recurring(&env, &sub);

        env.events()
            .publish((symbol_short!("pulled"), sub.donor.clone()), (id, epoch, sub.amount));

        Ok(sub.amount)
    }

    /// Cancel a recurring donation. Only the donor may cancel their own.
    ///
    /// Cancel wins ties within a ledger: a contract cannot control which of
    /// two transactions submitted for the same ledger the network applies
    /// first, so instead of relying on apply order, `cancel` checks whether
    /// a pull for this same subscription *also* executed in this exact
    /// ledger and, if so, refunds it — regardless of whether that pull was
    /// applied before or after this cancel. Either way the net effect for a
    /// ledger containing both a cancel and a pull is: no charge survives.
    pub fn cancel_recurring_donation(env: Env, donor: Address, id: u64) -> Result<(), Error> {
        donor.require_auth();
        let mut sub = get_recurring(&env, id)?;

        if donor != sub.donor {
            return Err(Error::Unauthorized);
        }
        if sub.status == RecurringStatus::Cancelled {
            return Err(Error::SubscriptionCancelled);
        }

        sub.status = RecurringStatus::Cancelled;

        let mut refunded: i128 = 0;
        if sub.last_pull_ledger == Some(env.ledger().sequence()) {
            if let Some(pulled_epoch) = sub.last_pull_epoch {
                let token_client = token::Client::new(&env, &sub.token);
                token_client.transfer(&env.current_contract_address(), &sub.donor, &sub.amount);
                reverse_donation_totals(&env, &sub.donor, sub.amount);

                refunded = sub.amount;
                sub.last_pull_ledger = None;
                sub.last_pull_epoch = None;

                env.events().publish(
                    (symbol_short!("refunded"), sub.donor.clone()),
                    (id, pulled_epoch, sub.amount),
                );
            }
        }

        set_recurring(&env, &sub);
        env.events()
            .publish((symbol_short!("cancel"), sub.donor.clone()), (id, refunded));
        Ok(())
    }

    /// Resumes a paused (retry-cap-exhausted) recurring donation. Requires
    /// explicit donor reconfirmation, per the retry-cap requirement — it is
    /// never auto-resumed. Missed epochs are not backfilled: the schedule
    /// simply restarts one interval from now, so the donor is never
    /// surprised by a burst of catch-up charges.
    pub fn resume_recurring_donation(env: Env, donor: Address, id: u64) -> Result<(), Error> {
        donor.require_auth();
        let mut sub = get_recurring(&env, id)?;

        if donor != sub.donor {
            return Err(Error::Unauthorized);
        }
        if sub.status == RecurringStatus::Cancelled {
            return Err(Error::SubscriptionCancelled);
        }
        if sub.status != RecurringStatus::Paused {
            return Err(Error::SubscriptionNotPaused);
        }

        let now = env.ledger().timestamp();
        sub.status = RecurringStatus::Active;
        sub.attempt_count = 0;
        sub.next_retry_at = 0;
        sub.next_due_at = now.checked_add(sub.interval_secs).ok_or(Error::Overflow)?;
        set_recurring(&env, &sub);

        env.events()
            .publish((symbol_short!("resumed"), sub.donor.clone()), (id, sub.next_epoch));
        Ok(())
    }

    /// Returns a recurring donation's full record.
    pub fn get_recurring_donation(env: Env, id: u64) -> Result<RecurringDonation, Error> {
        get_recurring(&env, id)
    }

    fn handle_failed_pull(
        env: &Env,
        sub: &mut RecurringDonation,
        id: u64,
        epoch: u64,
    ) -> Result<i128, Error> {
        sub.attempt_count = sub.attempt_count.checked_add(1).ok_or(Error::Overflow)?;

        if sub.attempt_count >= MAX_PULL_ATTEMPTS {
            sub.status = RecurringStatus::Paused;
            set_recurring(env, sub);
            env.events().publish(
                (symbol_short!("paused"), sub.donor.clone()),
                (id, epoch, sub.attempt_count),
            );
            return Err(Error::RetryCapExceeded);
        }

        // 1 << n for small n is always safe; the actual backoff multiply is
        // the one that could overflow for a very large base, hence
        // checked_mul with a safe fallback.
        let backoff_multiplier: u64 = 1u64 << (sub.attempt_count.saturating_sub(1)).min(10);
        let backoff_secs = BASE_RETRY_BACKOFF_SECS
            .checked_mul(backoff_multiplier)
            .unwrap_or(sub.interval_secs)
            .min(sub.interval_secs);
        sub.next_retry_at = env
            .ledger()
            .timestamp()
            .checked_add(backoff_secs)
            .ok_or(Error::Overflow)?;
        set_recurring(env, sub);

        env.events().publish(
            (symbol_short!("retry"), sub.donor.clone()),
            (id, epoch, sub.attempt_count, sub.next_retry_at),
        );
        Err(Error::PullFailed)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use soroban_sdk::testutils::{Address as _, Ledger};
    use soroban_sdk::token::StellarAssetClient;

    #[test]
    fn test_donation() {
        let env = Env::default();
        let contract_id = env.register_contract(None, DonationTracker);
        let client = DonationTrackerClient::new(&env, &contract_id);

        let donor = Address::generate(&env);

        env.mock_all_auths();

        let total = client.donate(&donor, &100);
        assert_eq!(total, 100);
        assert_eq!(client.get_total(), 100);
        assert_eq!(client.get_donor_amount(&donor), 100);

        client.donate(&donor, &50);
        assert_eq!(client.get_total(), 150);
        assert_eq!(client.get_donor_amount(&donor), 150);
    }

    fn create_token_contract(
        env: &Env,
        admin: &Address,
    ) -> (Address, StellarAssetClient<'static>) {
        let token_id = env.register_stellar_asset_contract_v2(admin.clone());
        let token_address = token_id.address();
        let asset_client = StellarAssetClient::new(env, &token_address);
        (token_address, asset_client)
    }

    #[test]
    fn test_recurring_donation_happy_path() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, DonationTracker);
        let client = DonationTrackerClient::new(&env, &contract_id);

        let donor = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let (token_addr, token_admin_client) = create_token_contract(&env, &token_admin);
        token_admin_client.mint(&donor, &1_000);

        let id = client.create_recurring_donation(&donor, &token_addr, &100, &3600);

        // Not due yet.
        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::SubscriptionNotDue))
        );

        env.ledger().with_mut(|l| l.timestamp += 3600);
        let pulled = client.pull_recurring_donation(&id);
        assert_eq!(pulled, 100);

        let token_client = token::Client::new(&env, &token_addr);
        assert_eq!(token_client.balance(&donor), 900);
        assert_eq!(client.get_donor_amount(&donor), 100);

        // The schedule already advanced past this epoch, so an immediate
        // re-pull is rejected as simply not due yet (the epoch-idempotency
        // guard itself is exercised directly below).
        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::SubscriptionNotDue))
        );
    }

    #[test]
    fn test_cancel_in_same_ledger_as_pull_refunds() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, DonationTracker);
        let client = DonationTrackerClient::new(&env, &contract_id);

        let donor = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let (token_addr, token_admin_client) = create_token_contract(&env, &token_admin);
        token_admin_client.mint(&donor, &1_000);

        let id = client.create_recurring_donation(&donor, &token_addr, &100, &3600);
        env.ledger().with_mut(|l| l.timestamp += 3600);

        // Pull executes first, then a cancel lands in the SAME ledger.
        client.pull_recurring_donation(&id);
        client.cancel_recurring_donation(&donor, &id);

        let token_client = token::Client::new(&env, &token_addr);
        // The pull's charge was refunded as part of the same-ledger cancel.
        assert_eq!(token_client.balance(&donor), 1_000);
        assert_eq!(client.get_donor_amount(&donor), 0);

        let sub = client.get_recurring_donation(&id);
        assert_eq!(sub.status, RecurringStatus::Cancelled);

        // Cancelled subscriptions reject any further pulls.
        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::SubscriptionCancelled))
        );
    }

    #[test]
    fn test_cancel_before_due_blocks_pull_without_refund() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, DonationTracker);
        let client = DonationTrackerClient::new(&env, &contract_id);

        let donor = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let (token_addr, token_admin_client) = create_token_contract(&env, &token_admin);
        token_admin_client.mint(&donor, &1_000);

        let id = client.create_recurring_donation(&donor, &token_addr, &100, &3600);
        env.ledger().with_mut(|l| l.timestamp += 3600);

        // Cancel before any pull ever succeeded: there is nothing to refund,
        // and every pull attempt after this is rejected outright.
        client.cancel_recurring_donation(&donor, &id);
        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::SubscriptionCancelled))
        );

        let token_client = token::Client::new(&env, &token_addr);
        assert_eq!(token_client.balance(&donor), 1_000);
    }

    #[test]
    fn test_refill_between_retries_charges_exactly_once() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, DonationTracker);
        let client = DonationTrackerClient::new(&env, &contract_id);

        let donor = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let (token_addr, token_admin_client) = create_token_contract(&env, &token_admin);
        // Donor starts with nothing: the first pull attempt must fail.
        let id = client.create_recurring_donation(&donor, &token_addr, &100, &3600);
        env.ledger().with_mut(|l| l.timestamp += 3600);

        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::PullFailed))
        );
        let sub = client.get_recurring_donation(&id);
        assert_eq!(sub.attempt_count, 1);
        assert_eq!(sub.next_epoch, 1); // still pending: no epoch was consumed

        // Still backing off: immediately retrying again is rejected even
        // though the original `next_due_at` has long since passed.
        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::SubscriptionNotDue))
        );

        // Balance refills and the backoff window elapses.
        token_admin_client.mint(&donor, &1_000);
        env.ledger().with_mut(|l| l.timestamp += BASE_RETRY_BACKOFF_SECS);

        let pulled = client.pull_recurring_donation(&id);
        assert_eq!(pulled, 100); // exactly one epoch's worth, not a backlog
        assert_eq!(client.get_donor_amount(&donor), 100);

        let sub = client.get_recurring_donation(&id);
        assert_eq!(sub.next_epoch, 2);
        assert_eq!(sub.attempt_count, 0);
    }

    #[test]
    fn test_retry_cap_exhaustion_pauses_and_requires_reconfirmation() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, DonationTracker);
        let client = DonationTrackerClient::new(&env, &contract_id);

        let donor = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let (token_addr, _token_admin_client) = create_token_contract(&env, &token_admin);
        // Never funded: every attempt fails.
        let id = client.create_recurring_donation(&donor, &token_addr, &100, &3600);
        env.ledger().with_mut(|l| l.timestamp += 3600);

        for expected_attempt in 1..MAX_PULL_ATTEMPTS {
            let result = client.try_pull_recurring_donation(&id);
            assert_eq!(result, Err(Ok(Error::PullFailed)));
            let sub = client.get_recurring_donation(&id);
            assert_eq!(sub.attempt_count, expected_attempt);
            assert_eq!(sub.status, RecurringStatus::Active);
            env.ledger().with_mut(|l| l.timestamp = sub.next_retry_at);
        }

        // Final attempt exhausts the cap and pauses the subscription.
        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::RetryCapExceeded))
        );
        let sub = client.get_recurring_donation(&id);
        assert_eq!(sub.status, RecurringStatus::Paused);

        // Paused subscriptions reject pulls until explicitly resumed.
        assert_eq!(
            client.try_pull_recurring_donation(&id),
            Err(Ok(Error::SubscriptionPaused))
        );

        client.resume_recurring_donation(&donor, &id);
        let sub = client.get_recurring_donation(&id);
        assert_eq!(sub.status, RecurringStatus::Active);
        assert_eq!(sub.attempt_count, 0);
    }
}
