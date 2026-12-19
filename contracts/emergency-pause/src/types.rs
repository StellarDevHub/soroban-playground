// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

use soroban_sdk::{contracterror, contracttype, Address};

// ── Errors ────────────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    AlreadyInState = 4,
    ContractPaused = 5,
    InsufficientSignatures = 6,
    ProposalNotFound = 7,
    ProposalAlreadyExecuted = 8,
    ProposalExpired = 9,
    GuardianAlreadyAdded = 10,
    GuardianNotFound = 11,
    TimeLockNotExpired = 12,
    InvalidThreshold = 13,
    AlreadyExists = 14,
    AlreadySigned = 15,
    NoPendingUnpause = 16,
    EmergencyWithdrawNotAllowed = 17,
    InsufficientBalance = 18,
    AdminAlreadyAdded = 19,
    AdminNotFound = 20,
    DuplicateSigner = 21,
    InvalidAmount = 22,
    TokenNotSet = 23,
    Overflow = 24,
    InvalidPauseDuration = 25,
    GroupPaused = 26,
}

// ── Pause groups ──────────────────────────────────────────────────────────────

/// Function groups that can be paused independently.
///
/// Views and user exits (e.g. emergency withdrawals) are intentionally not
/// represented here and must never be pausable.
#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum PauseGroup {
    Deposits = 0,
    Borrows = 1,
    Liquidations = 2,
    Transfers = 3,
}

/// On-chain record for a per-group pause.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PauseRecord {
    pub paused: bool,
    /// 0 means no expiry (indefinite until unpaused by quorum flow).
    pub expires_at: u64,
    /// Caller-supplied reason code for accountability.
    pub reason_code: u32,
    /// Guardian/admin identity that created the pause.
    pub paused_by: Address,
    pub paused_at: u64,
}

// ── Storage keys ──────────────────────────────────────────────────────────────

#[contracttype]
pub enum InstanceKey {
    Admins,
    AdminThreshold,
    Guardians,
    GuardianThreshold,
    Paused,
    PauseReason,
    PauseTimestamp,
    UnpauseEta,
    Token,
}

#[contracttype]
pub enum DataKey {
    Balance(Address),
    GroupPause(u32),
}
