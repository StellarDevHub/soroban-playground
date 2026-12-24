use soroban_sdk::{contracttype, Address, Env, Vec};

use crate::types::{Error, TimeSample, VestingSchedule};

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Count,
    Schedule(u32),
    /// Recent (sequence, timestamp) samples, one per ledger (#2315).
    TimeSamples,
}

/// Number of recent ledger samples kept for the median time bound.
pub const TIME_SAMPLE_WINDOW: u32 = 5;

pub fn get_time_samples(env: &Env) -> Vec<TimeSample> {
    env.storage()
        .instance()
        .get(&DataKey::TimeSamples)
        .unwrap_or(Vec::new(env))
}

/// Record the current ledger's (sequence, timestamp), at most once per
/// ledger, keeping the most recent `TIME_SAMPLE_WINDOW` samples.
pub fn record_time_sample(env: &Env) {
    let sequence = env.ledger().sequence();
    let mut samples = get_time_samples(env);
    if let Some(last) = samples.last() {
        if last.sequence >= sequence {
            return;
        }
    }
    samples.push_back(TimeSample {
        sequence,
        timestamp: env.ledger().timestamp(),
    });
    while samples.len() > TIME_SAMPLE_WINDOW {
        samples.pop_front();
    }
    env.storage().instance().set(&DataKey::TimeSamples, &samples);
}

pub fn is_initialized(env: &Env) -> bool {
    env.storage().instance().has(&DataKey::Admin)
}

pub fn set_admin(env: &Env, admin: &Address) {
    env.storage().instance().set(&DataKey::Admin, admin);
}

pub fn get_admin(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(Error::NotInitialized)
}

pub fn next_id(env: &Env) -> u32 {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::Count)
        .unwrap_or(0u32)
        + 1;
    env.storage().instance().set(&DataKey::Count, &count);
    count
}

pub fn get_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::Count)
        .unwrap_or(0u32)
}

pub fn save_schedule(env: &Env, s: &VestingSchedule) {
    env.storage().persistent().set(&DataKey::Schedule(s.id), s);
}

pub fn load_schedule(env: &Env, id: u32) -> Result<VestingSchedule, Error> {
    env.storage()
        .persistent()
        .get(&DataKey::Schedule(id))
        .ok_or(Error::ScheduleNotFound)
}
