#![no_std]

mod types;

#[cfg(test)]
mod test;

use soroban_sdk::{contract, contractimpl, symbol_short, Address, Env, String};

use crate::types::{CredentialClassConfig, DataKey, Error, Identity, IdentityStatus, InstanceKey};

/// Identity Registry Contract
///
/// Allows users to register a self-sovereign identity, update their metadata,
/// and lets a designated admin verify or revoke identities.
///
/// Lifecycle:
///   1. Admin calls `initialize`
///   2. User calls `register` → identity stored with status `Pending`
///   3. Admin calls `verify` → status → `Verified`
///   4. Admin (or owner) calls `revoke` → status → `Revoked`
///   5. Owner can call `update_metadata` at any time while identity is active
#[contract]
pub struct IdentityRegistryContract;

#[contractimpl]
impl IdentityRegistryContract {
    // ── Initialisation ────────────────────────────────────────────────────────

    /// Initialise the registry with an admin address.
    /// Must be called exactly once before any other function.
    pub fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        if is_initialized(&env) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&InstanceKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&InstanceKey::Initialized, &true);
        env.storage()
            .instance()
            .set(&InstanceKey::CredentialCounter, &0u64);
        env.events()
            .publish((symbol_short!("init"),), admin.clone());
        Ok(())
    }

    // ── Admin helpers ─────────────────────────────────────────────────────────

    /// Transfer admin rights to a new address (admin only).
    pub fn transfer_admin(env: Env, new_admin: Address) -> Result<(), Error> {
        let admin = get_admin(&env)?;
        admin.require_auth();
        env.storage()
            .instance()
            .set(&InstanceKey::Admin, &new_admin);
        env.events().publish((symbol_short!("adm_tx"),), new_admin);
        Ok(())
    }

    /// Configure expiry/grace/warning behavior for a credential class.
    pub fn set_class_config(
        env: Env,
        admin: Address,
        class_id: u32,
        grace_window_secs: u64,
        warning_lead_secs: u64,
    ) -> Result<(), Error> {
        let stored_admin = get_admin(&env)?;
        admin.require_auth();
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        let cfg = CredentialClassConfig {
            grace_window_secs,
            warning_lead_secs,
        };
        env.storage()
            .persistent()
            .set(&DataKey::ClassConfig(class_id), &cfg);
        env.events().publish(
            (symbol_short!("classcfg"), class_id),
            (grace_window_secs, warning_lead_secs),
        );
        Ok(())
    }

    pub fn get_class_config(env: Env, class_id: u32) -> Option<CredentialClassConfig> {
        env.storage()
            .persistent()
            .get(&DataKey::ClassConfig(class_id))
    }

    // ── Identity management ───────────────────────────────────────────────────

    /// Register a new identity for `owner` (no expiry, default class).
    pub fn register(
        env: Env,
        owner: Address,
        display_name: String,
        metadata_uri: String,
    ) -> Result<(), Error> {
        Self::register_with_expiry(env, owner, display_name, metadata_uri, 0, 0)
    }

    /// Register a new identity with explicit credential class and expiry.
    /// `expires_at == 0` means no expiry.
    pub fn register_with_expiry(
        env: Env,
        owner: Address,
        display_name: String,
        metadata_uri: String,
        class_id: u32,
        expires_at: u64,
    ) -> Result<(), Error> {
        assert_initialized(&env)?;
        owner.require_auth();

        validate_identity_fields(&display_name, &metadata_uri)?;
        if has_identity(&env, &owner) {
            return Err(Error::AlreadyRegistered);
        }
        if expires_at != 0 && expires_at <= env.ledger().timestamp() {
            return Err(Error::InvalidExpiry);
        }

        let now = env.ledger().timestamp();
        let credential_id = next_credential_id(&env);
        let identity = Identity {
            owner: owner.clone(),
            credential_id,
            version: 1,
            class_id,
            display_name,
            metadata_uri,
            status: IdentityStatus::Pending,
            registered_at: now,
            updated_at: now,
            expires_at,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Identity(owner.clone()), &identity);
        env.events().publish(
            (symbol_short!("register"),),
            (owner, credential_id, class_id, expires_at),
        );
        Ok(())
    }

    /// Update the display name and/or metadata URI for an existing identity.
    /// Only the owner may call this. The identity must not be revoked.
    pub fn update_metadata(
        env: Env,
        owner: Address,
        display_name: String,
        metadata_uri: String,
    ) -> Result<(), Error> {
        assert_initialized(&env)?;
        owner.require_auth();

        validate_identity_fields(&display_name, &metadata_uri)?;

        let mut identity = get_identity(&env, &owner)?;
        if identity.status == IdentityStatus::Revoked {
            return Err(Error::IdentityRevoked);
        }

        identity.display_name = display_name;
        identity.metadata_uri = metadata_uri;
        identity.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&DataKey::Identity(owner.clone()), &identity);
        env.events().publish((symbol_short!("updated"),), owner);
        Ok(())
    }

    /// Verify an identity (admin only).  Moves status from Pending → Verified.
    pub fn verify(env: Env, owner: Address) -> Result<(), Error> {
        let admin = get_admin(&env)?;
        admin.require_auth();

        let mut identity = get_identity(&env, &owner)?;
        if identity.status != IdentityStatus::Pending {
            return Err(Error::InvalidStatus);
        }

        identity.status = IdentityStatus::Verified;
        identity.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&DataKey::Identity(owner.clone()), &identity);
        env.events().publish((symbol_short!("verified"),), owner);
        Ok(())
    }

    /// Renew a credential (issuer/admin hook). Extends expiry while keeping the
    /// same credential id and incrementing version. Works during grace to preserve
    /// continuity.
    pub fn renew_credential(
        env: Env,
        issuer: Address,
        owner: Address,
        new_expires_at: u64,
    ) -> Result<u32, Error> {
        let admin = get_admin(&env)?;
        issuer.require_auth();
        if issuer != admin {
            return Err(Error::Unauthorized);
        }

        let mut identity = get_identity(&env, &owner)?;
        if identity.status == IdentityStatus::Revoked {
            return Err(Error::IdentityRevoked);
        }
        if new_expires_at == 0 || new_expires_at <= env.ledger().timestamp() {
            return Err(Error::InvalidExpiry);
        }

        identity.expires_at = new_expires_at;
        identity.version = identity.version.saturating_add(1);
        identity.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&DataKey::Identity(owner.clone()), &identity);
        env.events().publish(
            (symbol_short!("renewed"),),
            (owner, identity.credential_id, identity.version, new_expires_at),
        );
        Ok(identity.version)
    }

    /// Emit an expiry-warning event when the credential is within its class lead time.
    /// Returns true if a warning was emitted.
    pub fn check_expiry_warning(env: Env, owner: Address) -> Result<bool, Error> {
        let identity = get_identity(&env, &owner)?;
        let Some(cfg) = get_class_config(&env, identity.class_id) else {
            return Ok(false);
        };
        if identity.expires_at == 0 || cfg.warning_lead_secs == 0 {
            return Ok(false);
        }
        let now = env.ledger().timestamp();
        if now >= identity.expires_at {
            return Ok(false);
        }
        let warn_from = identity.expires_at.saturating_sub(cfg.warning_lead_secs);
        if now >= warn_from {
            env.events().publish(
                (symbol_short!("expwarn"),),
                (owner, identity.credential_id, identity.expires_at, identity.version),
            );
            return Ok(true);
        }
        Ok(false)
    }

    /// Revoke an identity. Can be called by admin or the owner themselves.
    /// Once revoked the identity cannot transition to any other status.
    pub fn revoke(env: Env, caller: Address, owner: Address) -> Result<(), Error> {
        let admin = get_admin(&env)?;
        caller.require_auth();

        if caller != admin && caller != owner {
            return Err(Error::Unauthorized);
        }

        let mut identity = get_identity(&env, &owner)?;
        if identity.status == IdentityStatus::Revoked {
            return Err(Error::AlreadyRevoked);
        }

        identity.status = IdentityStatus::Revoked;
        identity.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&DataKey::Identity(owner.clone()), &identity);
        env.events().publish((symbol_short!("revoked"),), owner);
        Ok(())
    }

    // ── Read-only queries ─────────────────────────────────────────────────────

    /// Fetch an identity record. Returns `IdentityNotFound` if not registered.
    pub fn get_identity(env: Env, owner: Address) -> Result<Identity, Error> {
        get_identity(&env, &owner)
    }

    /// Returns `true` if `owner` has a registered identity.
    pub fn has_identity(env: Env, owner: Address) -> bool {
        has_identity(&env, &owner)
    }

    /// Returns `true` if the identity is Verified and not past grace expiry.
    /// During grace window, verified credentials remain valid for read/limited actions.
    pub fn is_verified(env: Env, owner: Address) -> Result<bool, Error> {
        let identity = get_identity(&env, &owner)?;
        if identity.status != IdentityStatus::Verified {
            return Ok(false);
        }
        Ok(!is_past_grace(&env, &identity))
    }

    /// Returns true when credential is within grace window (expired but still readable).
    pub fn is_in_grace(env: Env, owner: Address) -> Result<bool, Error> {
        let identity = get_identity(&env, &owner)?;
        Ok(is_in_grace_window(&env, &identity))
    }

    /// Returns true when credential is past expiry+grace (hard rejected).
    pub fn is_expired(env: Env, owner: Address) -> Result<bool, Error> {
        let identity = get_identity(&env, &owner)?;
        Ok(is_past_grace(&env, &identity))
    }

    /// Read/limited-action validity: verified and not past grace.
    pub fn is_valid_for_read(env: Env, owner: Address) -> Result<bool, Error> {
        Self::is_verified(env, owner)
    }

    /// Returns `true` if the contract has been initialised.
    pub fn is_initialized(env: Env) -> bool {
        is_initialized(&env)
    }

    /// Returns the current admin address.
    pub fn get_admin(env: Env) -> Result<Address, Error> {
        get_admin(&env)
    }
}

// ── Module-private helpers ────────────────────────────────────────────────────

fn is_initialized(env: &Env) -> bool {
    env.storage()
        .instance()
        .get::<_, bool>(&InstanceKey::Initialized)
        .unwrap_or(false)
}

fn assert_initialized(env: &Env) -> Result<(), Error> {
    if !is_initialized(env) {
        Err(Error::NotInitialized)
    } else {
        Ok(())
    }
}

fn get_admin(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&InstanceKey::Admin)
        .ok_or(Error::NotInitialized)
}

fn has_identity(env: &Env, owner: &Address) -> bool {
    env.storage()
        .persistent()
        .has(&DataKey::Identity(owner.clone()))
}

fn get_identity(env: &Env, owner: &Address) -> Result<Identity, Error> {
    env.storage()
        .persistent()
        .get(&DataKey::Identity(owner.clone()))
        .ok_or(Error::IdentityNotFound)
}

fn validate_identity_fields(display_name: &String, metadata_uri: &String) -> Result<(), Error> {
    if display_name.len() == 0 {
        return Err(Error::EmptyDisplayName);
    }
    if display_name.len() > 64 {
        return Err(Error::DisplayNameTooLong);
    }
    if metadata_uri.len() == 0 {
        return Err(Error::EmptyMetadataUri);
    }
    if metadata_uri.len() > 256 {
        return Err(Error::MetadataUriTooLong);
    }
    Ok(())
}

fn next_credential_id(env: &Env) -> u64 {
    let current: u64 = env
        .storage()
        .instance()
        .get(&InstanceKey::CredentialCounter)
        .unwrap_or(0);
    let next = current.saturating_add(1);
    env.storage()
        .instance()
        .set(&InstanceKey::CredentialCounter, &next);
    next
}

fn get_class_config(env: &Env, class_id: u32) -> Option<CredentialClassConfig> {
    env.storage()
        .persistent()
        .get(&DataKey::ClassConfig(class_id))
}

fn grace_window_secs(env: &Env, class_id: u32) -> u64 {
    get_class_config(env, class_id)
        .map(|c| c.grace_window_secs)
        .unwrap_or(0)
}

fn is_in_grace_window(env: &Env, identity: &Identity) -> bool {
    if identity.expires_at == 0 {
        return false;
    }
    let now = env.ledger().timestamp();
    if now < identity.expires_at {
        return false;
    }
    let grace_end = identity
        .expires_at
        .saturating_add(grace_window_secs(env, identity.class_id));
    now <= grace_end
}

fn is_past_grace(env: &Env, identity: &Identity) -> bool {
    if identity.expires_at == 0 {
        return false;
    }
    let now = env.ledger().timestamp();
    if now < identity.expires_at {
        return false;
    }
    let grace_end = identity
        .expires_at
        .saturating_add(grace_window_secs(env, identity.class_id));
    now > grace_end
}
