use soroban_sdk::{contracterror, contracttype, Address, String, Vec};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    SongNotFound = 3,
    InvalidSplits = 4,
    Unauthorized = 5,
    InvalidAmount = 6,
    ZeroAmount = 7,
    // ── Issue #1001 ──────────────────────────────────────────────────────────
    // `InvalidSplits` was previously returned for every validation failure in
    // the contract — a title that was too long, a license type that was too
    // long, an out-of-range royalty rate, a bad licence duration. A caller who
    // passed a perfectly good split table and an over-long title was told their
    // splits were invalid, which is actively misleading.
    //
    // These variants are additive: existing codes 1-7 keep their meaning and
    // their numbers, so nothing that decodes the old set breaks.
    /// Song ID was empty or exceeded the maximum length.
    InvalidSongId = 8,
    /// Song title was empty or exceeded the maximum length.
    InvalidTitle = 9,
    /// License type string was empty or exceeded the maximum length.
    InvalidLicenseType = 10,
    /// Royalty rate was outside the permitted basis-point range.
    InvalidRoyaltyRate = 11,
    /// License duration was outside the permitted range.
    InvalidDuration = 12,
    /// The same account appeared more than once in a split table.
    DuplicateSplitAccount = 13,
    /// An accumulator would have overflowed its type.
    Overflow = 14,
    /// A license for this song and licensee does not exist.
    LicenseNotFound = 15,
    /// Settlement would violate the configured dust threshold.
    DustBelowThreshold = 16,
    /// No entitlement is currently available for settlement.
    NoPendingSettlement = 17,
    /// Dormancy period has not elapsed for sweep.
    DormancyNotReached = 18,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Split {
    pub account: Address,
    pub share: u32, // In basis points (1/10000)
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: Address,
    pub splits: Vec<Split>,
    pub total_royalty_earned: i128,
}

/// Usage tracking for licensing
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsageRecord {
    pub song_id: String,
    pub licensee: Address,
    pub usage_count: u32,
    pub total_paid: i128,
    pub last_payment_timestamp: u64,
}

/// License agreement
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct License {
    pub song_id: String,
    pub licensee: Address,
    pub license_type: String, // "streaming", "commercial", "sync"
    pub royalty_rate: u32,    // basis points
    pub active: bool,
    pub created_at: u64,
    pub expires_at: u64,
}

/// Revenue sharing configuration
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevenueShare {
    pub song_id: String,
    pub total_revenue: i128,
    pub distributed_revenue: i128,
    pub pending_distribution: i128,
    pub last_distribution_timestamp: u64,
}

/// Global policy for micro-royalty accounting.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoyaltyPolicy {
    pub admin: Address,
    /// Minimum amount that may be settled on-chain per payee.
    pub dust_threshold: i128,
    /// Seconds a sub-threshold balance must remain dormant before sweep.
    pub dormancy_period_seconds: u64,
}

/// Per-payee off-transfer entitlement ledger with error-feedback remainder.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PayeeEntitlement {
    pub song_id: String,
    pub payee: Address,
    /// Settled total transferred/recognized for payout.
    pub settled_total: i128,
    /// Settled total that was actually swept as dormant dust.
    pub swept_total: i128,
    /// Whole units accrued but not yet settled.
    pub pending_units: i128,
    /// Remainder numerator carried forward (mod TOTAL_SHARE_BASIS_POINTS).
    pub carry_numerator: i128,
    pub last_accrual_at: u64,
    pub last_settlement_at: u64,
}
