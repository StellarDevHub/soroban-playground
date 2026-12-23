#![no_std]

//! Intellectual Property Royalty Splitter — routes incoming revenue across
//! nested tiers of creators, producers and rights holders (issue #1836).
//!
//! ## Hierarchy
//!
//! The split configuration is a tree. An internal node is a splitter whose
//! children carry basis-point weights (10,000 bps = 100%); a leaf is a
//! beneficiary address. Nested sub-splitters model real-world arrangements
//! such as "20% to the Band, subdivided among 4 band members".
//!
//! ## Zero truncation loss (largest-remainder method)
//!
//! At every splitter node each child first receives the floor of
//! `amount * bps / 10,000`. The product is computed exactly in `i128`
//! (`MAX_AMOUNT` keeps it from overflowing), so the only error is the
//! fractional part, which is tracked explicitly as `amount * bps % 10,000`.
//! The node's leftover units (always fewer than its child count) are then
//! handed out one unit each to the children with the **largest fractional
//! remainders**. Ties are broken in a rotating order that advances with every
//! distribution, so equal-weight payees take turns receiving dust instead of
//! the first-declared child always winning.
//!
//! Consequences, all covered by tests:
//! * children's shares sum *exactly* to what the node received, so the sum of
//!   all leaf credits always equals the distributed amount at any depth;
//! * at every node each child's share is within one unit of its exact
//!   proportional entitlement;
//! * every distribution that assigns dust emits a `("splitter", "dust")`
//!   event with the number of residual units placed.
//!
//! ## Stranded balances and the dust sweep
//!
//! Distributions never strand dust, but tokens sent to the contract outside
//! `distribute` (a direct transfer, for example) are not owed to anyone. The
//! contract tracks the total owed per token, so such a surplus is exactly
//! `balance - total owed`. The admin may move that surplus with `sweep_dust`
//! only after the token has been dormant (no distribution or claim) for
//! `DUST_SWEEP_DORMANCY_SECS`, and the sweep emits an event. Owed balances are
//! never sweepable.
//!
//! ## Pull-over-push payments
//!
//! `distribute` never transfers to beneficiaries. It only credits internal
//! pull-payment balances keyed by `(beneficiary, token)`, so a malicious or
//! buggy recipient contract can never block a distribution — the worst it can
//! do is refuse its own `claim`, harming only itself. Beneficiaries withdraw
//! per token, at any time, via `claim`.
//!
//! ## Configuration terms
//!
//! The tree is set once at `initialize`. If the contract is initialised with
//! `updatable = true` the admin may later replace the tree (governance
//! upgrade); otherwise the configuration is immutable.
//!
//! ## Gas
//!
//! Distribution performs one storage read for the whole tree plus a single
//! in-memory walk: one token transfer in, O(nodes) arithmetic, O(leaves)
//! storage writes. Depth never multiplies storage accesses.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env, Symbol,
    Vec,
};

/// Basis points representing 100% of a node's allocation.
pub const BPS_DENOMINATOR: u32 = 10_000;
/// Maximum nesting depth of the beneficiary tree (root = depth 1).
pub const MAX_DEPTH: u32 = 3;
/// Maximum children a single splitter node may have.
pub const MAX_CHILDREN: u32 = 32;
/// Maximum leaf beneficiaries in the whole tree.
pub const MAX_LEAVES: u32 = 256;
/// Largest distributable amount, chosen so `amount * BPS_DENOMINATOR`
/// cannot overflow `i128`.
pub const MAX_AMOUNT: i128 = i128::MAX / BPS_DENOMINATOR as i128;
/// How long a token must see no distribution or claim before the admin may
/// sweep its unowed surplus (one year).
pub const DUST_SWEEP_DORMANCY_SECS: u64 = 365 * 24 * 60 * 60;

/// One weighted edge of a splitter node.
#[contracttype]
#[derive(Clone)]
pub struct Child {
    /// Share of the parent node's receipt, in basis points.
    pub share_bps: u32,
    /// The destination: either a leaf beneficiary or another splitter.
    pub node: Node,
}

/// A node of the beneficiary hierarchy.
#[contracttype]
#[derive(Clone)]
pub enum Node {
    /// A terminal rights holder. Credits accumulate in their pull balance.
    Beneficiary(Address),
    /// An internal tier that subdivides its receipt among `children`.
    /// The children's `share_bps` must sum to exactly 10,000.
    Splitter(Vec<Child>),
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Updatable,
    Tree,
    /// Pull-payment balance of `Address` in token `Address`.
    Owed(Address, Address),
    /// Sum of every beneficiary's `Owed` balance in a token.
    TotalOwed(Address),
    /// Ledger timestamp of the last distribution or claim in a token.
    LastActivity(Address),
    /// Number of distributions so far; seeds the dust tie-break rotation.
    Rotation,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotAuthorized = 2,
    /// The config is immutable but an update was attempted.
    ImmutableConfig = 3,
    /// A splitter's children do not sum to 10,000 bps, or a child has 0 bps.
    InvalidBps = 4,
    /// A splitter node had no children.
    EmptySplitter = 5,
    /// The tree nests deeper than `MAX_DEPTH`.
    TooDeep = 6,
    ZeroAmount = 7,
    NoTree = 8,
    NothingToClaim = 9,
    ArithmeticOverflow = 10,
    TooManyLeaves = 11,
    TooManyChildren = 12,
    /// The amount exceeds `MAX_AMOUNT`.
    AmountTooLarge = 13,
    /// Circular dependency or duplicate beneficiary in hierarchy.
    CircularDependency = 14,
    /// The token has seen activity within `DUST_SWEEP_DORMANCY_SECS`.
    NotDormant = 15,
    /// The contract holds no unowed surplus of the token.
    NothingToSweep = 16,
}

#[contract]
pub struct RoyaltySplitter;

#[contractimpl]
impl RoyaltySplitter {
    /// Initialise the splitter with an admin, the mutability flag, and the
    /// root of the beneficiary hierarchy. The tree is validated up front.
    pub fn initialize(env: Env, admin: Address, updatable: bool, tree: Node) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();

        Self::validate_tree(&env, &tree)?;
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::Updatable, &updatable);
        env.storage().instance().set(&DataKey::Tree, &tree);

        env.events()
            .publish((symbol_short!("splitter"), symbol_short!("init")), admin);

        Ok(())
    }

    /// Replace the beneficiary tree. Only the admin, and only when the
    /// contract was initialised as updatable (governance-upgradable terms).
    pub fn update_tree(env: Env, caller: Address, tree: Node) -> Result<(), Error> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NoTree)?;
        if caller != admin {
            return Err(Error::NotAuthorized);
        }
        caller.require_auth();

        let updatable: bool = env
            .storage()
            .instance()
            .get(&DataKey::Updatable)
            .unwrap_or(false);
        if !updatable {
            return Err(Error::ImmutableConfig);
        }

        Self::validate_tree(&env, &tree)?;
        env.storage().instance().set(&DataKey::Tree, &tree);

        env.events()
            .publish((symbol_short!("splitter"), symbol_short!("update")), caller);

        Ok(())
    }

    /// Route `amount` of `token` through the stored hierarchy into
    /// beneficiaries' pull-payment balances.
    ///
    /// The payer must have approved this contract as a token spender; the
    /// tokens are pulled in one transfer, then only internal balances are
    /// credited — no beneficiary code is ever invoked.
    pub fn distribute(env: Env, payer: Address, token: Address, amount: i128) -> Result<(), Error> {
        if amount <= 0 {
            return Err(Error::ZeroAmount);
        }
        if amount > MAX_AMOUNT {
            return Err(Error::AmountTooLarge);
        }
        payer.require_auth();

        let tree: Node = env
            .storage()
            .instance()
            .get(&DataKey::Tree)
            .ok_or(Error::NoTree)?;

        token::Client::new(&env, &token).transfer_from(
            &env.current_contract_address(),
            &payer,
            &env.current_contract_address(),
            &amount,
        );

        let rotation: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Rotation)
            .unwrap_or(0);
        let mut credits: Vec<(Address, i128)> = Vec::new(&env);
        let dust = Self::apply(&env, &tree, amount, rotation, &mut credits)?;
        env.storage()
            .instance()
            .set(&DataKey::Rotation, &rotation.wrapping_add(1));

        let mut credited: i128 = 0;
        for (beneficiary, share) in credits.iter() {
            let key = DataKey::Owed(beneficiary.clone(), token.clone());
            let prior: i128 = env.storage().persistent().get(&key).unwrap_or(0);
            let total = prior.checked_add(share).ok_or(Error::ArithmeticOverflow)?;
            env.storage().persistent().set(&key, &total);
            credited = credited
                .checked_add(share)
                .ok_or(Error::ArithmeticOverflow)?;
        }
        // Conservation is an invariant of `apply`; fail loudly if it ever breaks.
        if credited != amount {
            return Err(Error::ArithmeticOverflow);
        }
        Self::add_total_owed(&env, &token, amount)?;
        Self::touch(&env, &token);

        if dust > 0 {
            env.events().publish(
                (symbol_short!("splitter"), symbol_short!("dust")),
                (token.clone(), dust, rotation),
            );
        }
        env.events()
            .publish((Symbol::new(&env, "distribute"), token), (payer, amount));

        Ok(())
    }

    /// Withdraw the caller's accumulated balance in `token` (pull payment).
    pub fn claim(env: Env, beneficiary: Address, token: Address) -> Result<i128, Error> {
        beneficiary.require_auth();

        let key = DataKey::Owed(beneficiary.clone(), token.clone());
        let amount: i128 = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::NothingToClaim)?;
        if amount <= 0 {
            return Err(Error::NothingToClaim);
        }
        env.storage().persistent().remove(&key);
        Self::add_total_owed(&env, &token, -amount)?;
        Self::touch(&env, &token);

        token::Client::new(&env, &token).transfer(
            &env.current_contract_address(),
            &beneficiary,
            &amount,
        );

        env.events()
            .publish((symbol_short!("claim"), token), (beneficiary, amount));

        Ok(amount)
    }

    /// The caller's claimable balance in `token`.
    pub fn claimable(env: Env, beneficiary: Address, token: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Owed(beneficiary, token))
            .unwrap_or(0)
    }

    /// Sum of all beneficiaries' claimable balances in `token`.
    pub fn total_owed(env: Env, token: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::TotalOwed(token))
            .unwrap_or(0)
    }

    /// Tokens held beyond what is owed to beneficiaries (sent outside
    /// `distribute`). Distribution itself never leaves dust behind.
    pub fn sweepable(env: Env, token: Address) -> i128 {
        let balance = token::Client::new(&env, &token).balance(&env.current_contract_address());
        let owed = Self::total_owed(env.clone(), token);
        if balance > owed {
            balance - owed
        } else {
            0
        }
    }

    /// Governed sweep of a token's unowed surplus to `to`. Admin only, and
    /// only once the token has been dormant (no distribution or claim) for
    /// `DUST_SWEEP_DORMANCY_SECS`. Owed balances are never touched.
    pub fn sweep_dust(
        env: Env,
        caller: Address,
        token: Address,
        to: Address,
    ) -> Result<i128, Error> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NoTree)?;
        if caller != admin {
            return Err(Error::NotAuthorized);
        }
        caller.require_auth();

        let last: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::LastActivity(token.clone()))
            .unwrap_or(0);
        if env.ledger().timestamp() < last.saturating_add(DUST_SWEEP_DORMANCY_SECS) {
            return Err(Error::NotDormant);
        }
        let amount = Self::sweepable(env.clone(), token.clone());
        if amount <= 0 {
            return Err(Error::NothingToSweep);
        }
        token::Client::new(&env, &token).transfer(&env.current_contract_address(), &to, &amount);
        env.events().publish(
            (symbol_short!("splitter"), symbol_short!("sweep")),
            (token, to, amount),
        );
        Ok(amount)
    }

    /// Current dust tie-break rotation (the number of distributions so far).
    pub fn rotation(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Rotation)
            .unwrap_or(0)
    }

    /// The current beneficiary tree, if one has been stored.
    pub fn get_tree(env: Env) -> Option<Node> {
        env.storage().instance().get(&DataKey::Tree)
    }

    /// Compute the leaf credits for `amount` under `tree` without moving any
    /// funds. The returned credits sum to exactly `amount`. Exposed so the
    /// zero-truncation property is verifiable off chain. Uses the current
    /// rotation, so it matches what the next `distribute` would credit.
    pub fn preview_split(
        env: Env,
        tree: Node,
        amount: i128,
    ) -> Result<Vec<(Address, i128)>, Error> {
        if amount <= 0 {
            return Err(Error::ZeroAmount);
        }
        if amount > MAX_AMOUNT {
            return Err(Error::AmountTooLarge);
        }
        Self::validate_tree(&env, &tree)?;
        let rotation: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Rotation)
            .unwrap_or(0);
        let mut credits: Vec<(Address, i128)> = Vec::new(&env);
        Self::apply(&env, &tree, amount, rotation, &mut credits)?;
        Ok(credits)
    }

    // ── Internals ───────────────────────────────────────────────────────────

    /// Depth-first walk that credits leaves. Every splitter node hands its
    /// floor-division leftover to the children with the largest fractional
    /// remainders (ties rotate with `rotation`), so each node passes exactly
    /// its full receipt down the tree. Returns the total dust units placed.
    fn apply(
        env: &Env,
        node: &Node,
        amount: i128,
        rotation: u32,
        credits: &mut Vec<(Address, i128)>,
    ) -> Result<i128, Error> {
        match node {
            Node::Beneficiary(address) => {
                Self::accumulate(credits, address.clone(), amount);
                Ok(0)
            }
            Node::Splitter(children) => {
                let n = children.len();
                let denominator = BPS_DENOMINATOR as i128;
                let mut shares: Vec<i128> = Vec::new(env);
                // Fractional part of each child's exact share, in 1/10,000 units.
                let mut remainders: Vec<i128> = Vec::new(env);
                let mut allocated: i128 = 0;
                for child in children.iter() {
                    let product = amount
                        .checked_mul(child.share_bps as i128)
                        .ok_or(Error::ArithmeticOverflow)?;
                    let share = product / denominator;
                    shares.push_back(share);
                    remainders.push_back(product % denominator);
                    allocated = allocated
                        .checked_add(share)
                        .ok_or(Error::ArithmeticOverflow)?;
                }

                // Leftover = sum of fractional parts, so 0 <= leftover < n.
                let leftover = amount
                    .checked_sub(allocated)
                    .ok_or(Error::ArithmeticOverflow)?;
                let start = if n == 0 { 0 } else { rotation % n };
                let mut placed: i128 = 0;
                while placed < leftover {
                    // Pick the unbumped child with the largest remainder; scan
                    // from the rotating start so ties take turns.
                    let mut best: Option<u32> = None;
                    let mut best_rem: i128 = 0;
                    for k in 0..n {
                        let i = (start + k) % n;
                        let rem = remainders.get(i).unwrap();
                        if rem > 0 && (best.is_none() || rem > best_rem) {
                            best = Some(i);
                            best_rem = rem;
                        }
                    }
                    let i = best.ok_or(Error::ArithmeticOverflow)?;
                    shares.set(i, shares.get(i).unwrap() + 1);
                    // Each child receives at most one dust unit per node.
                    remainders.set(i, 0);
                    placed += 1;
                }

                let mut dust = leftover;
                for (i, child) in children.iter().enumerate() {
                    let share = shares.get(i as u32).unwrap();
                    if share > 0 {
                        dust = dust
                            .checked_add(Self::apply(env, &child.node, share, rotation, credits)?)
                            .ok_or(Error::ArithmeticOverflow)?;
                    }
                }
                Ok(dust)
            }
        }
    }

    fn add_total_owed(env: &Env, token: &Address, delta: i128) -> Result<(), Error> {
        let key = DataKey::TotalOwed(token.clone());
        let prior: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        let next = prior.checked_add(delta).ok_or(Error::ArithmeticOverflow)?;
        env.storage().persistent().set(&key, &next.max(0));
        Ok(())
    }

    fn touch(env: &Env, token: &Address) {
        env.storage().persistent().set(
            &DataKey::LastActivity(token.clone()),
            &env.ledger().timestamp(),
        );
    }

    /// Add `amount` to `address`'s entry, preserving first-seen order so the
    /// preview output is deterministic.
    fn accumulate(credits: &mut Vec<(Address, i128)>, address: Address, amount: i128) {
        for i in 0..credits.len() {
            let mut entry = credits.get(i).unwrap();
            if entry.0 == address {
                entry.1 = entry.1.saturating_add(amount);
                credits.set(i, entry);
                return;
            }
        }
        credits.push_back((address, amount));
    }

    /// Structural validation of a tree: per-node bps sums, child/leaf/depth
    /// bounds, and cycle detection. Runs once at set time so the distribution walk never re-checks.
    fn validate_tree(env: &Env, node: &Node) -> Result<(), Error> {
        let mut leaves: u32 = 0;
        let mut visited: Vec<Address> = Vec::new(env);
        Self::validate_node(env, node, 1, &mut leaves, &mut visited)
    }

    fn validate_node(
        env: &Env,
        node: &Node,
        depth: u32,
        leaves: &mut u32,
        visited: &mut Vec<Address>,
    ) -> Result<(), Error> {
        if depth > MAX_DEPTH {
            return Err(Error::TooDeep);
        }
        match node {
            Node::Beneficiary(addr) => {
                for v in visited.iter() {
                    if v == *addr {
                        return Err(Error::CircularDependency);
                    }
                }
                visited.push_back(addr.clone());
                *leaves = leaves.checked_add(1).ok_or(Error::ArithmeticOverflow)?;
                if *leaves > MAX_LEAVES {
                    return Err(Error::TooManyLeaves);
                }
                Ok(())
            }
            Node::Splitter(children) => {
                if children.is_empty() {
                    return Err(Error::EmptySplitter);
                }
                if children.len() > MAX_CHILDREN {
                    return Err(Error::TooManyChildren);
                }
                let mut total: u32 = 0;
                for child in children.iter() {
                    if child.share_bps == 0 {
                        return Err(Error::InvalidBps);
                    }
                    total = total
                        .checked_add(child.share_bps)
                        .ok_or(Error::ArithmeticOverflow)?;
                    Self::validate_node(env, &child.node, depth + 1, leaves, visited)?;
                }
                if total != BPS_DENOMINATOR {
                    return Err(Error::InvalidBps);
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod test;
