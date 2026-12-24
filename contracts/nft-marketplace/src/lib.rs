#![no_std]

//! NFT marketplace with enforced creator royalties and a wash-trade fee floor
//! (CONTRACT-221).
//!
//! * **Atomic royalty enforcement.** A listed NFT is held in the
//!   marketplace's custody until it sells or the listing is cancelled, so it
//!   cannot be moved outside the settlement path while listed. Every sale
//!   pays the marketplace fee and the creator royalty from the proceeds in
//!   the same transaction. When the admin has registered a collection's
//!   royalty (`set_collection_royalty`), listings of that collection always
//!   use it; a seller cannot lower it or redirect it.
//! * **Fee floor.** The marketplace fee is `max(2.5% of the price, the
//!   payment token's fee floor)` (`set_fee_floor`), so self-dealing volume
//!   always costs at least the floor per trade. Sales and bids that cannot
//!   cover the floor plus royalty are rejected.
//! * **Wash-trade flag.** Each collection remembers its recent sellers. A
//!   sale whose buyer sold the same collection within `WASH_WINDOW_SECS` (or
//!   is the seller) is flagged `tainted` in the `sale` event so indexers can
//!   exclude that volume.

#[cfg(test)]
mod test;

use soroban_sdk::{contract, contractimpl, contracttype, symbol_short, token, Address, Env, Vec};

/// Marketplace fee in parts per thousand (2.5%).
pub const MARKETPLACE_FEE_PER_MILLE: i128 = 25;
/// Window in which a buyer who recently sold the collection is flagged.
pub const WASH_WINDOW_SECS: u64 = 30 * 24 * 60 * 60;
/// Recent sellers remembered per collection.
pub const MAX_RECENT_OWNERS: u32 = 16;

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Listing(u64),
    AuctionPaymentToken(u64),
    ListingCount,
    Admin,
    FeeRecipient,
    /// Registered creator royalty for a collection: `(recipient, per mille)`.
    CollectionRoyalty(Address),
    /// Minimum marketplace fee per payment token.
    FeeFloor(Address),
    /// Recent `(seller, timestamp)` pairs per collection.
    RecentOwners(Address),
}

#[contracttype]
#[derive(Clone)]
pub struct Listing {
    pub seller: Address,
    pub nft_contract: Address,
    pub price: i128,
    pub is_auction: bool,
    pub end_time: u64,
    pub highest_bidder: Option<Address>,
    pub highest_bid: i128,
    pub royalty_recipient: Address,
    pub royalty_percent: u32, // Out of 1000 (e.g. 25 = 2.5%)
    pub active: bool,
}

#[contract]
pub struct NftMarketplace;

#[contractimpl]
impl NftMarketplace {
    pub fn init(env: Env, admin: Address, fee_recipient: Address) {
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::FeeRecipient, &fee_recipient);
        env.storage().instance().set(&DataKey::ListingCount, &0u64);
    }

    pub fn list_nft(
        env: Env,
        seller: Address,
        nft_contract: Address,
        price: i128,
        is_auction: bool,
        duration: u64,
        royalty_recipient: Address,
        royalty_percent: u32,
    ) -> u64 {
        seller.require_auth();
        if royalty_percent > 100 {
            panic!("Royalty cannot exceed 10%");
        }
        // A registered collection royalty always wins over seller input.
        let (royalty_recipient, royalty_percent) =
            match Self::collection_royalty(env.clone(), nft_contract.clone()) {
                Some(registered) => registered,
                None => (royalty_recipient, royalty_percent),
            };

        // Transfer NFT to this contract
        let nft_client = token::Client::new(&env, &nft_contract);
        nft_client.transfer(&seller, &env.current_contract_address(), &1);

        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ListingCount)
            .unwrap_or(0);
        count += 1;

        let end_time = env.ledger().timestamp() + duration;

        let listing = Listing {
            seller,
            nft_contract,
            price,
            is_auction,
            end_time,
            highest_bidder: None,
            highest_bid: 0,
            royalty_recipient,
            royalty_percent,
            active: true,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Listing(count), &listing);
        env.storage().instance().set(&DataKey::ListingCount, &count);

        count
    }

    pub fn buy_or_bid(
        env: Env,
        buyer: Address,
        listing_id: u64,
        payment_token: Address,
        bid_amount: i128,
    ) {
        buyer.require_auth();
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        if !listing.active {
            panic!("Listing is not active");
        }

        let token_client = token::Client::new(&env, &payment_token);

        if !listing.is_auction {
            if bid_amount < listing.price {
                panic!("Insufficient payment");
            }
            // Execute fixed price sale: fee, royalty and seller leg together.
            Self::pay_out(
                &env,
                listing_id,
                &listing,
                &buyer,
                &buyer,
                &payment_token,
                bid_amount,
            );

            // Transfer NFT to buyer
            let nft_client = token::Client::new(&env, &listing.nft_contract);
            nft_client.transfer(&env.current_contract_address(), &buyer, &1);

            listing.active = false;
        } else {
            // Auction bid
            if env.ledger().timestamp() >= listing.end_time {
                panic!("Auction ended");
            }
            if bid_amount <= listing.highest_bid || bid_amount < listing.price {
                panic!("Bid too low");
            }
            // The winning bid must be able to pay the fee floor and royalty.
            let (fee, royalty) = Self::split(&env, &listing, &payment_token, bid_amount);
            if fee + royalty > bid_amount {
                panic!("Bid below fee floor");
            }

            let payment_token_key = DataKey::AuctionPaymentToken(listing_id);
            let stored_payment_token: Option<Address> =
                env.storage().persistent().get(&payment_token_key);
            if let Some(stored_payment_token) = stored_payment_token {
                assert!(
                    stored_payment_token == payment_token,
                    "Auction payment token cannot change"
                );
            } else {
                env.storage()
                    .persistent()
                    .set(&payment_token_key, &payment_token);
            }

            // Escrow the replacement bid before refunding the previous one.
            token_client.transfer(&buyer, &env.current_contract_address(), &bid_amount);

            // Refund previous bidder
            if let Some(prev_bidder) = &listing.highest_bidder {
                token_client.transfer(
                    &env.current_contract_address(),
                    prev_bidder,
                    &listing.highest_bid,
                );
            }

            listing.highest_bidder = Some(buyer);
            listing.highest_bid = bid_amount;

            // Bid extension (10 minutes)
            if listing.end_time - env.ledger().timestamp() < 600 {
                listing.end_time += 600;
            }
        }

        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
    }

    pub fn settle_auction(env: Env, listing_id: u64, payment_token: Address) {
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        if !listing.is_auction || !listing.active {
            panic!("Not an active auction");
        }
        if env.ledger().timestamp() < listing.end_time {
            panic!("Auction not ended yet");
        }

        let nft_client = token::Client::new(&env, &listing.nft_contract);

        if let Some(winner) = &listing.highest_bidder {
            let stored_payment_token: Option<Address> = env
                .storage()
                .persistent()
                .get(&DataKey::AuctionPaymentToken(listing_id));
            assert!(
                stored_payment_token == Some(payment_token.clone()),
                "Settlement token does not match auction escrow"
            );
            Self::pay_out(
                &env,
                listing_id,
                &listing,
                &env.current_contract_address(),
                winner,
                &payment_token,
                listing.highest_bid,
            );

            nft_client.transfer(&env.current_contract_address(), winner, &1);
        } else {
            // No bids, return to seller
            nft_client.transfer(&env.current_contract_address(), &listing.seller, &1);
        }

        listing.active = false;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
    }

    pub fn cancel_listing(env: Env, seller: Address, listing_id: u64) {
        seller.require_auth();
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        if !listing.active {
            panic!("Not active");
        }
        if listing.seller != seller {
            panic!("Not the seller");
        }
        if listing.is_auction && listing.highest_bidder.is_some() {
            panic!("Cannot cancel auction with bids");
        }

        let nft_client = token::Client::new(&env, &listing.nft_contract);
        nft_client.transfer(&env.current_contract_address(), &seller, &1);

        listing.active = false;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
    }

    /// Registers the creator royalty for a collection (admin only). Listings
    /// of that collection always use it.
    pub fn set_collection_royalty(
        env: Env,
        admin: Address,
        nft_contract: Address,
        recipient: Address,
        royalty_percent: u32,
    ) {
        Self::require_admin(&env, &admin);
        if royalty_percent > 100 {
            panic!("Royalty cannot exceed 10%");
        }
        env.storage().persistent().set(
            &DataKey::CollectionRoyalty(nft_contract.clone()),
            &(recipient.clone(), royalty_percent),
        );
        env.events().publish(
            (symbol_short!("royalty"), nft_contract),
            (recipient, royalty_percent),
        );
    }

    pub fn collection_royalty(env: Env, nft_contract: Address) -> Option<(Address, u32)> {
        env.storage()
            .persistent()
            .get(&DataKey::CollectionRoyalty(nft_contract))
    }

    /// Sets the minimum marketplace fee charged in `payment_token` (admin).
    pub fn set_fee_floor(env: Env, admin: Address, payment_token: Address, amount: i128) {
        Self::require_admin(&env, &admin);
        if amount < 0 {
            panic!("Fee floor cannot be negative");
        }
        env.storage()
            .instance()
            .set(&DataKey::FeeFloor(payment_token.clone()), &amount);
        env.events()
            .publish((symbol_short!("feefloor"), payment_token), amount);
    }

    pub fn fee_floor(env: Env, payment_token: Address) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::FeeFloor(payment_token))
            .unwrap_or(0)
    }

    /// `(marketplace fee, royalty, seller revenue)` for a sale at `amount`.
    pub fn quote(
        env: Env,
        listing_id: u64,
        payment_token: Address,
        amount: i128,
    ) -> (i128, i128, i128) {
        let listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        let (fee, royalty) = Self::split(&env, &listing, &payment_token, amount);
        (fee, royalty, amount - fee - royalty)
    }
}

impl NftMarketplace {
    fn require_admin(env: &Env, admin: &Address) {
        admin.require_auth();
        let stored: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        if stored != *admin {
            panic!("Not the admin");
        }
    }

    /// Marketplace fee (2.5%, never below the token's floor) and royalty.
    fn split(env: &Env, listing: &Listing, payment_token: &Address, amount: i128) -> (i128, i128) {
        let floor: i128 = env
            .storage()
            .instance()
            .get(&DataKey::FeeFloor(payment_token.clone()))
            .unwrap_or(0);
        let fee = (amount * MARKETPLACE_FEE_PER_MILLE / 1000).max(floor);
        let royalty = amount * (listing.royalty_percent as i128) / 1000;
        (fee, royalty)
    }

    /// Pays fee, royalty and seller from `from` atomically, records the sale
    /// for wash-trade detection and emits the `sale` event.
    fn pay_out(
        env: &Env,
        listing_id: u64,
        listing: &Listing,
        from: &Address,
        buyer: &Address,
        payment_token: &Address,
        amount: i128,
    ) {
        let (fee, royalty) = Self::split(env, listing, payment_token, amount);
        if fee + royalty > amount {
            panic!("Price below fee floor");
        }
        let seller_revenue = amount - fee - royalty;
        let fee_recipient: Address = env
            .storage()
            .instance()
            .get(&DataKey::FeeRecipient)
            .unwrap();
        let token_client = token::Client::new(env, payment_token);
        if fee > 0 {
            token_client.transfer(from, &fee_recipient, &fee);
        }
        if royalty > 0 {
            token_client.transfer(from, &listing.royalty_recipient, &royalty);
        }
        if seller_revenue > 0 {
            token_client.transfer(from, &listing.seller, &seller_revenue);
        }

        let tainted =
            Self::record_and_check_wash(env, &listing.nft_contract, &listing.seller, buyer);
        env.events().publish(
            (symbol_short!("sale"), listing_id),
            (
                buyer.clone(),
                listing.seller.clone(),
                amount,
                fee,
                royalty,
                tainted,
            ),
        );
    }

    /// True if `buyer` is the seller or sold this collection within
    /// `WASH_WINDOW_SECS`; then records `seller` as a recent owner.
    fn record_and_check_wash(
        env: &Env,
        nft_contract: &Address,
        seller: &Address,
        buyer: &Address,
    ) -> bool {
        let now = env.ledger().timestamp();
        let key = DataKey::RecentOwners(nft_contract.clone());
        let recent: Vec<(Address, u64)> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(env));
        let mut tainted = buyer == seller;
        let mut kept: Vec<(Address, u64)> = Vec::new(env);
        for (owner, at) in recent.iter() {
            if now.saturating_sub(at) > WASH_WINDOW_SECS {
                continue;
            }
            if owner == *buyer {
                tainted = true;
            }
            kept.push_back((owner, at));
        }
        kept.push_back((seller.clone(), now));
        while kept.len() > MAX_RECENT_OWNERS {
            kept.remove(0);
        }
        env.storage().persistent().set(&key, &kept);
        tainted
    }
}
