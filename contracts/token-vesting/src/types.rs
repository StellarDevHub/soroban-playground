use soroban_sdk::{contracterror, contracttype, Address, Vec};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    ScheduleNotFound = 3,
    CliffNotReached = 4,
    NothingToRelease = 5,
    Unauthorized = 6,
    InvalidSchedule = 7,
    MilestoneNotFound = 8,
    MilestoneAlreadyApproved = 9,
    AlreadyRevoked = 10,
    ScheduleRevoked = 11,
    ZeroAmount = 12,
}

/// A (ledger sequence, ledger timestamp) observation used to bound how far
/// the effective vesting clock may run ahead of ledger progress (#2315).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeSample {
    pub sequence: u32,
    pub timestamp: u64,
}

/// Vesting schedule type
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VestingType {
    /// Linear: tokens unlock gradually after cliff
    Linear,
    /// Milestone: tokens unlock when admin approves each milestone
    Milestone,
    /// Linear over ledger sequence numbers (#2315). For this type the
    /// `cliff_timestamp`, `start_timestamp` and `end_timestamp` fields hold
    /// ledger sequence numbers, which are exact and consensus-agreed.
    LinearLedger,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct Milestone {
    pub description_hash: u64, // hash of description to save storage
    pub pct_bps: u32,          // basis points (100 bps = 1%), total must sum to 10000
    pub approved: bool,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct VestingSchedule {
    pub id: u32,
    pub beneficiary: Address,
    pub token: Address,
    pub total_amount: i128,
    pub released_amount: i128,
    pub cliff_timestamp: u64, // unix timestamp when cliff ends
    pub start_timestamp: u64, // vesting start
    pub end_timestamp: u64,   // vesting end (linear only)
    pub vesting_type: VestingType,
    pub milestones: Vec<Milestone>,
    pub revoked: bool,
    pub created_at: u64,
}
