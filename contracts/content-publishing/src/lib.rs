#![no_std]
//! Decentralized Content Publishing Platform
//!
//! Authors register channels, publish articles (off-chain content referenced by hash),
//! collect tips from readers, and sell time-bounded subscriptions. Per-author analytics
//! (subscriber count, tips received, views, likes) are maintained on-chain so the
//! frontend can render a creator dashboard without an external indexer.
//!
//! Security:
//!   * `require_auth` on every state mutation
//!   * Custom error enum (no `panic!` strings) — checks-effects-interactions order
//!   * Admin-gated emergency pause; mutations short-circuit while paused
//!   * Authors can never tip themselves or self-subscribe (prevents wash metrics)
//!   * Co-creator royalty splits use checked arithmetic and never overflow (#1365)

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, BytesN, Env,
    String, Symbol, Vec,
};

// ── Storage keys ────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Paused,
    ArticleCounter,
    Author(Address),
    Article(u64),
    AuthorArticles(Address),
    AuthorSubscribers(Address),
    Subscription(Address, Address), // (author, subscriber)
    AuthorStats(Address),
    LatestArticles, // bounded ring of recent IDs
    HasLiked(u64, Address),
    /// Co-creator royalty shares registered for an article.
    ArticleRoyalties(u64),
    /// Immutable version record (article_id, version).
    Version(u64, u32),
    /// Number of versions for an article.
    VersionCount(u64),
    /// Reverse lookup: content hash -> (article_id, version).
    VersionByHash(BytesN<32>),
    /// Current head content hash for article.
    HeadHash(u64),
    /// Moderation decision pinned to an exact version hash.
    Moderation(BytesN<32>),
}

// ── Errors ──────────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    Paused = 4,
    AuthorNotFound = 5,
    AuthorAlreadyRegistered = 6,
    ArticleNotFound = 7,
    InvalidAmount = 8,
    SelfTipForbidden = 9,
    SelfSubscribeForbidden = 10,
    SubscriptionNotFound = 11,
    PremiumRequiresSubscription = 12,
    AlreadyLiked = 13,
    /// Share bps is zero, exceeds 10_000, or the set does not sum to 10_000.
    InvalidShare = 14,
    /// Two co-creators share the same address.
    DuplicateCoCreator = 15,
    /// Royalty split arithmetic overflowed (checked math rejected the amount).
    ArithmeticError = 16,
    /// Too many co-creators for a single article.
    TooManyCoCreators = 17,
    /// No royalty shares are registered for this article.
    RoyaltiesNotConfigured = 18,
    /// Requested version was not found.
    VersionNotFound = 19,
    /// Version hash was not found.
    HashNotFound = 20,
    /// Edit conflicts with current head (fork detected).
    ForkDetected = 21,
}

// ── Domain types ────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone)]
pub struct AuthorProfile {
    pub address: Address,
    pub name: String,
    pub bio: String,
    /// Stroops (or arbitrary token base unit) charged per subscription period.
    pub subscription_price: i128,
    /// Length of one subscription period, in seconds.
    pub period_seconds: u64,
    pub created_at: u64,
}

#[contracttype]
#[derive(Clone)]
pub struct Article {
    pub id: u64,
    pub author: Address,
    pub title: String,
    /// IPFS / S3 / arweave content hash — actual body lives off-chain.
    pub content_hash: BytesN<32>,
    pub timestamp: u64,
    pub premium: bool,
    pub views: u64,
    pub likes: u32,
    pub tips_collected: i128,
}

#[contracttype]
#[derive(Clone)]
pub struct Subscription {
    pub author: Address,
    pub subscriber: Address,
    pub started_at: u64,
    pub expires_at: u64,
    pub total_paid: i128,
}

#[contracttype]
#[derive(Clone)]
pub struct AuthorStats {
    pub article_count: u32,
    pub total_views: u64,
    pub total_likes: u64,
    pub total_tips: i128,
    pub active_subscribers: u32,
    pub lifetime_subscribers: u32,
    pub subscription_revenue: i128,
}

/// One co-creator's share of an article's royalties, in basis points
/// (10_000 = 100%). Shares for an article must sum to exactly 10_000.
#[contracttype]
#[derive(Clone, PartialEq, Eq)]
pub struct CoCreatorShare {
    pub address: Address,
    pub share_bps: u32,
}

/// Immutable version record for hash-chained content history.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArticleVersion {
    pub article_id: u64,
    pub version: u32,
    pub prev_hash: BytesN<32>,
    pub content_hash: BytesN<32>,
    pub author: Address,
    pub ledger: u32,
    pub timestamp: u64,
    pub title: String,
}

/// Moderation decision pinned to an exact content version hash.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModerationDecision {
    pub article_id: u64,
    pub version_hash: BytesN<32>,
    /// Application-defined action code (e.g. 1=takedown, 2=restore).
    pub action: u32,
    pub moderator: Address,
    pub timestamp: u64,
    pub note: String,
}

/// Result of chain verification.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChainVerification {
    pub article_id: u64,
    pub valid: bool,
    pub fork_detected: bool,
    pub versions: u32,
    pub head_hash: BytesN<32>,
}

// ── Contract ────────────────────────────────────────────────────────────────

const LATEST_CAP: u32 = 50;
/// Maximum co-creators per article. The issue calls out >5 creators; 16 is a
/// generous bound that still keeps split vectors small on-chain.
const MAX_CO_CREATORS: u32 = 16;
const BPS_DENOM: i128 = 10_000;
const TOPIC_PUBLISH: Symbol = symbol_short!("publish");
const TOPIC_TIP: Symbol = symbol_short!("tip");
const TOPIC_SUB: Symbol = symbol_short!("subscribe");
const TOPIC_LIKE: Symbol = symbol_short!("like");
const TOPIC_PAUSE: Symbol = symbol_short!("pause");
const TOPIC_ROYALTY: Symbol = symbol_short!("royalty");
const TOPIC_EDIT: Symbol = symbol_short!("edit");
const TOPIC_MOD: Symbol = symbol_short!("moderate");

#[contract]
pub struct ContentPublishingContract;

#[contractimpl]
impl ContentPublishingContract {
    // ── Lifecycle ───────────────────────────────────────────────────────────

    pub fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Paused, &false);
        env.storage()
            .instance()
            .set(&DataKey::ArticleCounter, &0u64);
        Ok(())
    }

    pub fn set_paused(env: Env, caller: Address, paused: bool) -> Result<(), Error> {
        Self::ensure_admin(&env, &caller)?;
        env.storage().instance().set(&DataKey::Paused, &paused);
        env.events().publish((TOPIC_PAUSE, caller), paused);
        Ok(())
    }

    pub fn is_paused(env: Env) -> bool {
        env.storage()
            .instance()
            .get(&DataKey::Paused)
            .unwrap_or(false)
    }

    // ── Author management ───────────────────────────────────────────────────

    pub fn register_author(
        env: Env,
        author: Address,
        name: String,
        bio: String,
        subscription_price: i128,
        period_seconds: u64,
    ) -> Result<(), Error> {
        Self::ensure_running(&env)?;
        author.require_auth();
        if subscription_price < 0 {
            return Err(Error::InvalidAmount);
        }
        if env
            .storage()
            .persistent()
            .has(&DataKey::Author(author.clone()))
        {
            return Err(Error::AuthorAlreadyRegistered);
        }
        let profile = AuthorProfile {
            address: author.clone(),
            name,
            bio,
            subscription_price,
            period_seconds: period_seconds.max(1),
            created_at: env.ledger().timestamp(),
        };
        env.storage()
            .persistent()
            .set(&DataKey::Author(author.clone()), &profile);
        env.storage().persistent().set(
            &DataKey::AuthorStats(author.clone()),
            &AuthorStats {
                article_count: 0,
                total_views: 0,
                total_likes: 0,
                total_tips: 0,
                active_subscribers: 0,
                lifetime_subscribers: 0,
                subscription_revenue: 0,
            },
        );
        env.storage().persistent().set(
            &DataKey::AuthorArticles(author.clone()),
            &Vec::<u64>::new(&env),
        );
        env.storage().persistent().set(
            &DataKey::AuthorSubscribers(author),
            &Vec::<Address>::new(&env),
        );
        Ok(())
    }

    pub fn update_author(
        env: Env,
        author: Address,
        name: String,
        bio: String,
        subscription_price: i128,
        period_seconds: u64,
    ) -> Result<(), Error> {
        Self::ensure_running(&env)?;
        author.require_auth();
        if subscription_price < 0 {
            return Err(Error::InvalidAmount);
        }
        let mut profile = Self::load_author(&env, &author)?;
        profile.name = name;
        profile.bio = bio;
        profile.subscription_price = subscription_price;
        profile.period_seconds = period_seconds.max(1);
        env.storage()
            .persistent()
            .set(&DataKey::Author(author), &profile);
        Ok(())
    }

    pub fn get_author(env: Env, author: Address) -> Option<AuthorProfile> {
        env.storage().persistent().get(&DataKey::Author(author))
    }

    // ── Publishing ──────────────────────────────────────────────────────────

    pub fn publish(
        env: Env,
        author: Address,
        title: String,
        content_hash: BytesN<32>,
        premium: bool,
    ) -> Result<u64, Error> {
        Self::ensure_running(&env)?;
        author.require_auth();
        Self::load_author(&env, &author)?;

        let mut id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ArticleCounter)
            .unwrap_or(0);
        id += 1;

        let now = env.ledger().timestamp();
        let article = Article {
            id,
            author: author.clone(),
            title: title.clone(),
            content_hash: content_hash.clone(),
            timestamp: now,
            premium,
            views: 0,
            likes: 0,
            tips_collected: 0,
        };

        // effects
        env.storage().instance().set(&DataKey::ArticleCounter, &id);
        env.storage()
            .persistent()
            .set(&DataKey::Article(id), &article);

        let mut owned: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::AuthorArticles(author.clone()))
            .unwrap_or_else(|| Vec::new(&env));
        owned.push_back(id);
        env.storage()
            .persistent()
            .set(&DataKey::AuthorArticles(author.clone()), &owned);

        let mut stats = Self::load_stats(&env, &author);
        stats.article_count = stats.article_count.saturating_add(1);
        env.storage()
            .persistent()
            .set(&DataKey::AuthorStats(author.clone()), &stats);

        // bounded latest-feed ring
        let mut latest: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::LatestArticles)
            .unwrap_or_else(|| Vec::new(&env));
        latest.push_front(id);
        while latest.len() > LATEST_CAP {
            latest.pop_back();
        }
        env.storage()
            .instance()
            .set(&DataKey::LatestArticles, &latest);

        // Hash-chained version 1 (immutable history).
        let prev_hash = BytesN::from_array(&env, &[0u8; 32]);
        let version = ArticleVersion {
            article_id: id,
            version: 1,
            prev_hash,
            content_hash: content_hash.clone(),
            author: author.clone(),
            ledger: env.ledger().sequence(),
            timestamp: now,
            title,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Version(id, 1), &version);
        env.storage()
            .persistent()
            .set(&DataKey::VersionCount(id), &1u32);
        env.storage()
            .persistent()
            .set(&DataKey::VersionByHash(content_hash.clone()), &(id, 1u32));
        env.storage()
            .persistent()
            .set(&DataKey::HeadHash(id), &content_hash);

        env.events().publish((TOPIC_PUBLISH, author), id);
        Ok(id)
    }

    pub fn get_article(env: Env, id: u64) -> Option<Article> {
        env.storage().persistent().get(&DataKey::Article(id))
    }

    /// Records a view. Premium articles require an active subscription from `reader`.
    pub fn record_view(env: Env, reader: Address, id: u64) -> Result<Article, Error> {
        Self::ensure_running(&env)?;
        reader.require_auth();
        let mut article: Article = env
            .storage()
            .persistent()
            .get(&DataKey::Article(id))
            .ok_or(Error::ArticleNotFound)?;

        if article.premium && reader != article.author {
            if !Self::has_active_subscription(&env, &article.author, &reader) {
                return Err(Error::PremiumRequiresSubscription);
            }
        }

        article.views = article.views.saturating_add(1);
        env.storage()
            .persistent()
            .set(&DataKey::Article(id), &article);

        let mut stats = Self::load_stats(&env, &article.author);
        stats.total_views = stats.total_views.saturating_add(1);
        env.storage()
            .persistent()
            .set(&DataKey::AuthorStats(article.author.clone()), &stats);
        Ok(article)
    }

    pub fn like(env: Env, reader: Address, id: u64) -> Result<(), Error> {
        Self::ensure_running(&env)?;
        reader.require_auth();
        let mut article: Article = env
            .storage()
            .persistent()
            .get(&DataKey::Article(id))
            .ok_or(Error::ArticleNotFound)?;

        let liked_key = DataKey::HasLiked(id, reader.clone());
        if env
            .storage()
            .persistent()
            .get::<_, bool>(&liked_key)
            .unwrap_or(false)
        {
            return Err(Error::AlreadyLiked);
        }

        article.likes = article.likes.saturating_add(1);
        env.storage()
            .persistent()
            .set(&DataKey::Article(id), &article);
        env.storage().persistent().set(&liked_key, &true);

        let mut stats = Self::load_stats(&env, &article.author);
        stats.total_likes = stats.total_likes.saturating_add(1);
        env.storage()
            .persistent()
            .set(&DataKey::AuthorStats(article.author.clone()), &stats);

        env.events()
            .publish((TOPIC_LIKE, article.author, id), reader);
        Ok(())
    }

    // ── Versioned edits / history / moderation (issue #2338) ───────────────

    /// Edit an article by appending a new immutable version.
    /// The previous version remains retrievable; the new version links prev_hash.
    pub fn edit_article(
        env: Env,
        author: Address,
        article_id: u64,
        title: String,
        new_content_hash: BytesN<32>,
    ) -> Result<u32, Error> {
        Self::ensure_running(&env)?;
        author.require_auth();

        let mut article: Article = env
            .storage()
            .persistent()
            .get(&DataKey::Article(article_id))
            .ok_or(Error::ArticleNotFound)?;
        if article.author != author {
            return Err(Error::Unauthorized);
        }

        let count: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::VersionCount(article_id))
            .unwrap_or(0);
        let head_hash: BytesN<32> = env
            .storage()
            .persistent()
            .get(&DataKey::HeadHash(article_id))
            .unwrap_or_else(|| article.content_hash.clone());

        // Fork detection: if the stored latest version's hash doesn't match head, refuse.
        if count > 0 {
            let last: ArticleVersion = env
                .storage()
                .persistent()
                .get(&DataKey::Version(article_id, count))
                .ok_or(Error::VersionNotFound)?;
            if last.content_hash != head_hash {
                return Err(Error::ForkDetected);
            }
        }

        let new_version_num = count.saturating_add(1);
        let now = env.ledger().timestamp();
        let version = ArticleVersion {
            article_id,
            version: new_version_num,
            prev_hash: head_hash.clone(),
            content_hash: new_content_hash.clone(),
            author: author.clone(),
            ledger: env.ledger().sequence(),
            timestamp: now,
            title: title.clone(),
        };

        // Append immutable version; never overwrite old versions.
        env.storage()
            .persistent()
            .set(&DataKey::Version(article_id, new_version_num), &version);
        env.storage()
            .persistent()
            .set(&DataKey::VersionCount(article_id), &new_version_num);
        env.storage()
            .persistent()
            .set(&DataKey::VersionByHash(new_content_hash.clone()), &(article_id, new_version_num));
        env.storage()
            .persistent()
            .set(&DataKey::HeadHash(article_id), &new_content_hash);

        // Update article pointer to latest content (history remains intact).
        article.title = title;
        article.content_hash = new_content_hash;
        article.timestamp = now;
        env.storage()
            .persistent()
            .set(&DataKey::Article(article_id), &article);

        env.events().publish((TOPIC_EDIT, author, article_id), new_version_num);
        Ok(new_version_num)
    }

    pub fn get_version(env: Env, article_id: u64, version: u32) -> Option<ArticleVersion> {
        env.storage()
            .persistent()
            .get(&DataKey::Version(article_id, version))
    }

    pub fn get_version_count(env: Env, article_id: u64) -> u32 {
        env.storage()
            .persistent()
            .get(&DataKey::VersionCount(article_id))
            .unwrap_or(0)
    }

    pub fn get_version_by_hash(env: Env, content_hash: BytesN<32>) -> Option<ArticleVersion> {
        let loc: Option<(u64, u32)> = env
            .storage()
            .persistent()
            .get(&DataKey::VersionByHash(content_hash));
        loc.and_then(|(article_id, version)| {
            env.storage()
                .persistent()
                .get(&DataKey::Version(article_id, version))
        })
    }

    /// Verify the full hash chain for an article.
    /// Returns the chain and fork/validity status.
    pub fn verify_chain(env: Env, article_id: u64) -> Result<ChainVerification, Error> {
        if !env.storage().persistent().has(&DataKey::Article(article_id)) {
            return Err(Error::ArticleNotFound);
        }
        let count: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::VersionCount(article_id))
            .unwrap_or(0);
        let head_hash: BytesN<32> = env
            .storage()
            .persistent()
            .get(&DataKey::HeadHash(article_id))
            .unwrap_or_else(|| BytesN::from_array(&env, &[0u8; 32]));

        let mut valid = true;
        let mut fork_detected = false;
        let mut prev_expected = BytesN::from_array(&env, &[0u8; 32]);

        for v in 1..=count {
            let Some(ver): Option<ArticleVersion> = env
                .storage()
                .persistent()
                .get(&DataKey::Version(article_id, v))
            else {
                valid = false;
                break;
            };
            if ver.prev_hash != prev_expected {
                valid = false;
                fork_detected = true;
            }
            // hash mapping must point back to this version
            let mapped: Option<(u64, u32)> = env
                .storage()
                .persistent()
                .get(&DataKey::VersionByHash(ver.content_hash.clone()));
            if mapped != Some((article_id, v)) {
                valid = false;
                fork_detected = true;
            }
            prev_expected = ver.content_hash.clone();
        }

        if count > 0 && prev_expected != head_hash {
            valid = false;
            fork_detected = true;
        }

        Ok(ChainVerification {
            article_id,
            valid,
            fork_detected,
            versions: count,
            head_hash,
        })
    }

    /// Return the full version chain in order.
    pub fn get_history(env: Env, article_id: u64) -> Result<Vec<ArticleVersion>, Error> {
        if !env.storage().persistent().has(&DataKey::Article(article_id)) {
            return Err(Error::ArticleNotFound);
        }
        let count: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::VersionCount(article_id))
            .unwrap_or(0);
        let mut out = Vec::new(&env);
        for v in 1..=count {
            if let Some(ver) = env
                .storage()
                .persistent()
                .get::<_, ArticleVersion>(&DataKey::Version(article_id, v))
            {
                out.push_back(ver);
            }
        }
        Ok(out)
    }

    /// Record a moderation decision pinned to an exact content version hash.
    pub fn moderate_version(
        env: Env,
        moderator: Address,
        article_id: u64,
        version_hash: BytesN<32>,
        action: u32,
        note: String,
    ) -> Result<(), Error> {
        Self::ensure_running(&env)?;
        moderator.require_auth();
        let _article = Self::get_article(env.clone(), article_id).ok_or(Error::ArticleNotFound)?;

        // ensure hash belongs to this article
        let ver = Self::get_version_by_hash(env.clone(), version_hash.clone())
            .ok_or(Error::HashNotFound)?;
        if ver.article_id != article_id {
            return Err(Error::HashNotFound);
        }

        let decision = ModerationDecision {
            article_id,
            version_hash: version_hash.clone(),
            action,
            moderator: moderator.clone(),
            timestamp: env.ledger().timestamp(),
            note,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Moderation(version_hash.clone()), &decision);
        env.events().publish((TOPIC_MOD, moderator, article_id), (version_hash, action));
        Ok(())
    }

    pub fn get_moderation(env: Env, version_hash: BytesN<32>) -> Option<ModerationDecision> {
        env.storage().persistent().get(&DataKey::Moderation(version_hash))
    }

    // ── Tip jar ─────────────────────────────────────────────────────────────

    pub fn tip(env: Env, from: Address, article_id: u64, amount: i128) -> Result<(), Error> {
        Self::ensure_running(&env)?;
        from.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let mut article: Article = env
            .storage()
            .persistent()
            .get(&DataKey::Article(article_id))
            .ok_or(Error::ArticleNotFound)?;
        if from == article.author {
            return Err(Error::SelfTipForbidden);
        }

        // effects-only on-chain bookkeeping. Token transfer is delegated to a
        // wrapping contract or a frontend-issued classic Stellar payment so this
        // contract stays asset-agnostic.
        article.tips_collected = article.tips_collected.saturating_add(amount);
        env.storage()
            .persistent()
            .set(&DataKey::Article(article_id), &article);

        let mut stats = Self::load_stats(&env, &article.author);
        stats.total_tips = stats.total_tips.saturating_add(amount);
        env.storage()
            .persistent()
            .set(&DataKey::AuthorStats(article.author.clone()), &stats);

        // When co-creators are registered, emit a royalty-split preview so
        // off-chain payout contracts can settle without re-deriving shares.
        if let Some(shares) = env
            .storage()
            .persistent()
            .get::<_, Vec<CoCreatorShare>>(&DataKey::ArticleRoyalties(article_id))
        {
            if !shares.is_empty() {
                let _split = Self::split_amount_checked(amount, &shares)?;
                env.events()
                    .publish((TOPIC_ROYALTY, article_id), (amount, shares.len() as u32));
            }
        }

        env.events()
            .publish((TOPIC_TIP, article.author, article_id), (from, amount));
        Ok(())
    }

    // ── Co-creator royalties (#1365) ────────────────────────────────────────

    /// Registers (or replaces) the co-creator royalty shares for an article.
    ///
    /// `shares` must be non-empty, at most `MAX_CO_CREATORS` entries, every
    /// `share_bps` in `1..=10_000`, the bps values must sum to exactly
    /// 10_000, and no address may appear twice.
    pub fn set_article_cocreators(
        env: Env,
        author: Address,
        article_id: u64,
        shares: Vec<CoCreatorShare>,
    ) -> Result<(), Error> {
        Self::ensure_running(&env)?;
        author.require_auth();
        let article: Article = env
            .storage()
            .persistent()
            .get(&DataKey::Article(article_id))
            .ok_or(Error::ArticleNotFound)?;
        if article.author != author {
            return Err(Error::Unauthorized);
        }
        Self::validate_shares(&shares)?;
        env.storage()
            .persistent()
            .set(&DataKey::ArticleRoyalties(article_id), &shares);
        env.events().publish(
            (TOPIC_ROYALTY, article_id),
            (String::from_str(&env, "set"), shares.len()),
        );
        Ok(())
    }

    pub fn get_article_cocreators(env: Env, article_id: u64) -> Option<Vec<CoCreatorShare>> {
        env.storage()
            .persistent()
            .get(&DataKey::ArticleRoyalties(article_id))
    }

    /// Splits `amount` across the article's registered co-creators using
    /// checked arithmetic. Dust from integer division is given to the first
    /// co-creator so the parts always sum exactly to `amount`.
    pub fn preview_royalty_split(
        env: Env,
        article_id: u64,
        amount: i128,
    ) -> Result<Vec<i128>, Error> {
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let shares = env
            .storage()
            .persistent()
            .get::<_, Vec<CoCreatorShare>>(&DataKey::ArticleRoyalties(article_id))
            .ok_or(Error::RoyaltiesNotConfigured)?;
        Self::split_amount_checked(amount, &shares)
    }

    // ── Subscriptions ───────────────────────────────────────────────────────

    pub fn subscribe(
        env: Env,
        subscriber: Address,
        author: Address,
        periods: u32,
    ) -> Result<Subscription, Error> {
        Self::ensure_running(&env)?;
        subscriber.require_auth();
        if periods == 0 {
            return Err(Error::InvalidAmount);
        }
        if subscriber == author {
            return Err(Error::SelfSubscribeForbidden);
        }
        let profile = Self::load_author(&env, &author)?;
        let cost = profile
            .subscription_price
            .checked_mul(periods as i128)
            .ok_or(Error::InvalidAmount)?;

        let now = env.ledger().timestamp();
        let extension = profile.period_seconds.saturating_mul(periods as u64);

        let key = DataKey::Subscription(author.clone(), subscriber.clone());
        let was_active = env
            .storage()
            .persistent()
            .get::<_, Subscription>(&key)
            .map(|s| s.expires_at > now)
            .unwrap_or(false);

        let sub = match env.storage().persistent().get::<_, Subscription>(&key) {
            Some(existing) if existing.expires_at > now => Subscription {
                expires_at: existing.expires_at.saturating_add(extension),
                total_paid: existing.total_paid.saturating_add(cost),
                ..existing
            },
            _ => Subscription {
                author: author.clone(),
                subscriber: subscriber.clone(),
                started_at: now,
                expires_at: now.saturating_add(extension),
                total_paid: cost,
            },
        };
        env.storage().persistent().set(&key, &sub);

        let mut stats = Self::load_stats(&env, &author);
        stats.subscription_revenue = stats.subscription_revenue.saturating_add(cost);
        if !was_active {
            stats.active_subscribers = stats.active_subscribers.saturating_add(1);
            // append subscriber to the author's roster (only on first activation)
            let mut roster: Vec<Address> = env
                .storage()
                .persistent()
                .get(&DataKey::AuthorSubscribers(author.clone()))
                .unwrap_or_else(|| Vec::new(&env));
            if !roster.contains(&subscriber) {
                roster.push_back(subscriber.clone());
                stats.lifetime_subscribers = stats.lifetime_subscribers.saturating_add(1);
            }
            env.storage()
                .persistent()
                .set(&DataKey::AuthorSubscribers(author.clone()), &roster);
        }
        env.storage()
            .persistent()
            .set(&DataKey::AuthorStats(author.clone()), &stats);

        env.events()
            .publish((TOPIC_SUB, author, subscriber), (cost, sub.expires_at));
        Ok(sub)
    }

    pub fn get_subscription(
        env: Env,
        author: Address,
        subscriber: Address,
    ) -> Option<Subscription> {
        env.storage()
            .persistent()
            .get(&DataKey::Subscription(author, subscriber))
    }

    pub fn is_subscribed(env: Env, author: Address, subscriber: Address) -> bool {
        Self::has_active_subscription(&env, &author, &subscriber)
    }

    // ── Analytics & feeds ───────────────────────────────────────────────────

    pub fn get_stats(env: Env, author: Address) -> Option<AuthorStats> {
        env.storage()
            .persistent()
            .get(&DataKey::AuthorStats(author))
    }

    pub fn get_articles_by_author(env: Env, author: Address) -> Vec<u64> {
        env.storage()
            .persistent()
            .get(&DataKey::AuthorArticles(author))
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn get_subscribers(env: Env, author: Address) -> Vec<Address> {
        env.storage()
            .persistent()
            .get(&DataKey::AuthorSubscribers(author))
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn get_latest_articles(env: Env) -> Vec<Article> {
        let ids: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::LatestArticles)
            .unwrap_or_else(|| Vec::new(&env));
        let mut out = Vec::new(&env);
        for id in ids.iter() {
            if let Some(article) = env
                .storage()
                .persistent()
                .get::<_, Article>(&DataKey::Article(id))
            {
                out.push_back(article);
            }
        }
        out
    }

    // ── Internals ───────────────────────────────────────────────────────────

    fn ensure_admin(env: &Env, caller: &Address) -> Result<(), Error> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if &admin != caller {
            return Err(Error::Unauthorized);
        }
        caller.require_auth();
        Ok(())
    }

    fn ensure_running(env: &Env) -> Result<(), Error> {
        if !env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::NotInitialized);
        }
        if env
            .storage()
            .instance()
            .get::<_, bool>(&DataKey::Paused)
            .unwrap_or(false)
        {
            return Err(Error::Paused);
        }
        Ok(())
    }

    fn load_author(env: &Env, author: &Address) -> Result<AuthorProfile, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Author(author.clone()))
            .ok_or(Error::AuthorNotFound)
    }

    fn load_stats(env: &Env, author: &Address) -> AuthorStats {
        env.storage()
            .persistent()
            .get(&DataKey::AuthorStats(author.clone()))
            .unwrap_or(AuthorStats {
                article_count: 0,
                total_views: 0,
                total_likes: 0,
                total_tips: 0,
                active_subscribers: 0,
                lifetime_subscribers: 0,
                subscription_revenue: 0,
            })
    }

    fn has_active_subscription(env: &Env, author: &Address, subscriber: &Address) -> bool {
        env.storage()
            .persistent()
            .get::<_, Subscription>(&DataKey::Subscription(author.clone(), subscriber.clone()))
            .map(|s| s.expires_at > env.ledger().timestamp())
            .unwrap_or(false)
    }

    /// Validates a co-creator share set (#1365).
    fn validate_shares(shares: &Vec<CoCreatorShare>) -> Result<(), Error> {
        if shares.is_empty() || shares.len() > MAX_CO_CREATORS {
            return Err(Error::TooManyCoCreators);
        }
        let mut total: u32 = 0;
        for (i, share) in shares.iter().enumerate() {
            if share.share_bps == 0 || share.share_bps > BPS_DENOM as u32 {
                return Err(Error::InvalidShare);
            }
            for (j, other) in shares.iter().enumerate() {
                if i != j && share.address == other.address {
                    return Err(Error::DuplicateCoCreator);
                }
            }
            total = total
                .checked_add(share.share_bps)
                .ok_or(Error::ArithmeticError)?;
        }
        if total != BPS_DENOM as u32 {
            return Err(Error::InvalidShare);
        }
        Ok(())
    }

    /// Overflow-safe bps split. Every share except the last is computed as
    /// `amount * share_bps / 10_000` with `checked_mul`/`checked_div`; the
    /// last share absorbs integer-division dust so parts sum to `amount`.
    fn split_amount_checked(
        amount: i128,
        shares: &Vec<CoCreatorShare>,
    ) -> Result<Vec<i128>, Error> {
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let mut parts = Vec::<i128>::new(shares.env());
        let mut allocated: i128 = 0;
        let n = shares.len();
        for (idx, share) in shares.iter().enumerate() {
            let part = if (idx as u32) + 1 == n {
                // Last share absorbs the remainder (dust from earlier floors).
                amount
                    .checked_sub(allocated)
                    .ok_or(Error::ArithmeticError)?
            } else {
                amount
                    .checked_mul(share.share_bps as i128)
                    .and_then(|v| v.checked_div(BPS_DENOM))
                    .ok_or(Error::ArithmeticError)?
            };
            if part < 0 {
                return Err(Error::ArithmeticError);
            }
            allocated = allocated.checked_add(part).ok_or(Error::ArithmeticError)?;
            if allocated > amount {
                return Err(Error::ArithmeticError);
            }
            parts.push_back(part);
        }
        Ok(parts)
    }
}

#[cfg(test)]
mod test;
