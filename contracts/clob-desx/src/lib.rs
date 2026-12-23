//! # Central limit order book (CLOB) DEX
//!
//! Escrowed limit, market, IOC and post-only orders on one base/quote pair,
//! matched by strict price-time priority (#2322).
//!
//! ## Price-time priority
//! Every order is stamped at placement with an arrival sequence number from
//! a contract-wide counter (and the ledger it arrived in). Resting orders are
//! kept sorted by `(price, seq)`: bids by price descending, asks by price
//! ascending, and within one price strictly by `seq` ascending. Ties are
//! therefore broken by the order in which placements were committed, never
//! by where a fill happens to land in a later transaction. Every fill event
//! carries both the maker's and the taker's sequence numbers so priority can
//! be audited off-chain.
//!
//! ## No dust
//! `min_fill` (in base units) is set at initialization:
//! - orders smaller than `min_fill` are rejected;
//! - a taker stops matching once its remaining amount drops below `min_fill`,
//!   so every fill is at least `min_fill`;
//! - a resting order whose remaining amount drops below `min_fill` after a
//!   fill is cancelled automatically, and its escrow is refunded in the same
//!   transaction;
//! - a taker remainder below `min_fill` is refunded instead of resting.
//!
//! So no order below `min_fill` is ever left open on the book.
//!
//! ## Settlement and rounding
//! Prices are quote units per base unit, scaled by `PRICE_SCALE` (10^7):
//! `quote = base * price / PRICE_SCALE`. Fills execute at the maker's price,
//! and rounding always favors the maker:
//! - **Maker sells (resting ask), taker buys:** the taker pays the seller
//!   `ceil(qty * price)` quote. The base comes out of the ask's escrow exactly.
//! - **Maker buys (resting bid), taker sells:** the bid's escrow pays the
//!   taker `floor(qty * price)` quote. The taker delivers the base exactly.
//! - A resting bid escrows `ceil(remaining * price)` quote. Its fills pay out
//!   `floor` amounts, and a sum of floors never exceeds the ceiling of the
//!   sum, so a bid's escrow can never go negative; whatever is left is
//!   refunded when the bid completes, is cancelled, or is auto-cancelled as
//!   dust.
//! - A resting ask escrows exactly its remaining base amount.

#![no_std]

#[cfg(test)]
mod test;

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env, Vec,
};

/// Price scale: prices are quote units per base unit times 10^7.
pub const PRICE_SCALE: u128 = 10_000_000;
/// Most resting orders per side (bounds the matching and insertion loops).
pub const MAX_BOOK_DEPTH: u32 = 200;
/// Most maker orders one taker can match against in a single call.
pub const MAX_FILLS_PER_ORDER: u32 = 50;

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderType {
    /// Match what crosses, rest the remainder.
    Limit = 0,
    /// Match immediately up to the given worst price; never rests.
    Market = 1,
    /// Immediate-or-cancel: like `Market`.
    IOC = 2,
    /// Rest only; rejected if it would match immediately.
    PostOnly = 3,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Buy = 0,
    Sell = 1,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Order {
    pub id: u64,
    pub trader: Address,
    pub side: Side,
    /// Quote per base unit, scaled by `PRICE_SCALE`.
    pub price: u128,
    /// Original base amount.
    pub amount: u128,
    /// Base amount still open.
    pub remaining: u128,
    /// Escrow still held for this order: quote for bids, base for asks.
    pub escrow: u128,
    pub order_type: OrderType,
    /// Arrival sequence number, committed at placement.
    pub seq: u64,
    /// Ledger the order arrived in.
    pub ledger: u32,
}

/// Market configuration, set once.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Market {
    pub admin: Address,
    pub base_token: Address,
    pub quote_token: Address,
    /// Minimum fill / resting size in base units.
    pub min_fill: u128,
}

#[contracttype]
pub enum DataKey {
    Market,
    /// Arrival sequence counter (also the order id source).
    OrderCounter,
    Order(u64),
    /// Resting bid ids, best first.
    Bids,
    /// Resting ask ids, best first.
    Asks,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    /// Amount is zero or below `min_fill`.
    BelowMinFill = 3,
    InvalidPrice = 4,
    /// A post-only order would have matched immediately.
    PostOnlyWouldCross = 5,
    OrderNotFound = 6,
    Unauthorized = 7,
    BookFull = 8,
    Overflow = 9,
    InvalidConfig = 10,
}

#[contract]
pub struct ClobDexContract;

#[contractimpl]
impl ClobDexContract {
    /// Configure the market. `min_fill` is the smallest order, fill and
    /// resting remainder allowed, in base units.
    pub fn initialize(
        env: Env,
        admin: Address,
        base_token: Address,
        quote_token: Address,
        min_fill: u128,
    ) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Market) {
            return Err(Error::AlreadyInitialized);
        }
        if min_fill == 0 || base_token == quote_token {
            return Err(Error::InvalidConfig);
        }
        admin.require_auth();
        let market = Market {
            admin,
            base_token,
            quote_token,
            min_fill,
        };
        env.storage().instance().set(&DataKey::Market, &market);
        env.events()
            .publish((symbol_short!("init"),), (market.base_token, market.quote_token, min_fill));
        Ok(())
    }

    /// Place an order. Crossing liquidity is matched by strict price-time
    /// priority at the makers' prices; a `Limit` remainder of at least
    /// `min_fill` rests on the book with its escrow. For `Market` and `IOC`
    /// orders `price` is the worst acceptable price. Returns the order id
    /// (equal to its arrival sequence number).
    pub fn place_order(
        env: Env,
        trader: Address,
        side: Side,
        price: u128,
        amount: u128,
        order_type: OrderType,
    ) -> Result<u64, Error> {
        trader.require_auth();
        let market = Self::market(&env)?;
        if amount == 0 || amount < market.min_fill {
            return Err(Error::BelowMinFill);
        }
        if price == 0 {
            return Err(Error::InvalidPrice);
        }

        // Commit the arrival sequence before anything else.
        let seq: u64 = env
            .storage()
            .instance()
            .get::<_, u64>(&DataKey::OrderCounter)
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(Error::Overflow)?;
        env.storage().instance().set(&DataKey::OrderCounter, &seq);
        let ledger = env.ledger().sequence();

        let mut opposite = Self::book(&env, Self::opposite(side));
        if order_type == OrderType::PostOnly {
            if let Some(best_id) = opposite.first() {
                let best = Self::load(&env, best_id)?;
                if Self::crosses(side, price, best.price) {
                    return Err(Error::PostOnlyWouldCross);
                }
            }
        }

        env.events().publish(
            (symbol_short!("place"), seq),
            (trader.clone(), side, price, amount, order_type, ledger),
        );

        let base = token::Client::new(&env, &market.base_token);
        let quote = token::Client::new(&env, &market.quote_token);
        let this = env.current_contract_address();

        // ── Match against the opposite side, best (price, seq) first ────────
        let mut remaining = amount;
        let mut fills: u32 = 0;
        while remaining >= market.min_fill && fills < MAX_FILLS_PER_ORDER {
            let maker_id = match opposite.first() {
                Some(id) => id,
                None => break,
            };
            let mut maker = Self::load(&env, maker_id)?;
            if !Self::crosses(side, price, maker.price) {
                break;
            }
            let qty = remaining.min(maker.remaining);
            let notional = qty.checked_mul(maker.price).ok_or(Error::Overflow)?;
            let quote_amount = match maker.side {
                // Maker sells: taker pays ceil, maker-favorable.
                Side::Sell => Self::div_ceil(notional, PRICE_SCALE),
                // Maker buys: maker pays floor, maker-favorable.
                Side::Buy => notional / PRICE_SCALE,
            };

            match maker.side {
                Side::Sell => {
                    // Base from the ask's escrow to the taker; quote from
                    // the taker straight to the maker.
                    base.transfer(&this, &trader, &Self::to_i128(qty)?);
                    if quote_amount > 0 {
                        quote.transfer(&trader, &maker.trader, &Self::to_i128(quote_amount)?);
                    }
                    maker.escrow = maker.escrow.checked_sub(qty).ok_or(Error::Overflow)?;
                }
                Side::Buy => {
                    // Base from the taker to the maker; quote from the bid's
                    // escrow to the taker.
                    base.transfer(&trader, &maker.trader, &Self::to_i128(qty)?);
                    if quote_amount > 0 {
                        quote.transfer(&this, &trader, &Self::to_i128(quote_amount)?);
                    }
                    maker.escrow = maker
                        .escrow
                        .checked_sub(quote_amount)
                        .ok_or(Error::Overflow)?;
                }
            }
            maker.remaining -= qty;
            remaining -= qty;
            fills += 1;

            env.events().publish(
                (symbol_short!("fill"), maker.id, seq),
                (maker.price, qty, quote_amount, maker.seq, seq),
            );

            if maker.remaining < market.min_fill {
                // Filled, or left with dust: close it and refund what is left.
                opposite.pop_front();
                Self::close(&env, &market, &maker, maker.remaining > 0)?;
            } else {
                env.storage()
                    .persistent()
                    .set(&DataKey::Order(maker.id), &maker);
            }
        }
        Self::save_book(&env, Self::opposite(side), &opposite);

        // ── Rest the remainder, or let it go ─────────────────────────────────
        let rests = matches!(order_type, OrderType::Limit | OrderType::PostOnly)
            && remaining >= market.min_fill;
        if rests {
            let escrow = match side {
                Side::Buy => Self::div_ceil(
                    remaining.checked_mul(price).ok_or(Error::Overflow)?,
                    PRICE_SCALE,
                ),
                Side::Sell => remaining,
            };
            let escrow_token = match side {
                Side::Buy => &quote,
                Side::Sell => &base,
            };
            if escrow > 0 {
                escrow_token.transfer(&trader, &this, &Self::to_i128(escrow)?);
            }
            let order = Order {
                id: seq,
                trader: trader.clone(),
                side,
                price,
                amount,
                remaining,
                escrow,
                order_type,
                seq,
                ledger,
            };
            env.storage().persistent().set(&DataKey::Order(seq), &order);
            Self::insert(&env, &order)?;
        } else if remaining > 0 {
            // Nothing was escrowed for the unmatched part, so nothing to move.
            env.events()
                .publish((symbol_short!("unfilled"), seq), remaining);
        }

        Ok(seq)
    }

    /// Cancel a resting order and refund its escrow. Owner only.
    pub fn cancel_order(env: Env, trader: Address, order_id: u64) -> Result<(), Error> {
        trader.require_auth();
        let market = Self::market(&env)?;
        let order = Self::load(&env, order_id)?;
        if order.trader != trader {
            return Err(Error::Unauthorized);
        }
        let mut book = Self::book(&env, order.side);
        if let Some(pos) = book.first_index_of(order_id) {
            book.remove(pos);
        }
        Self::save_book(&env, order.side, &book);
        Self::close(&env, &market, &order, false)?;
        env.events()
            .publish((symbol_short!("cancel"), order_id), order.remaining);
        Ok(())
    }

    /// A resting order.
    pub fn get_order(env: Env, order_id: u64) -> Result<Order, Error> {
        Self::load(&env, order_id)
    }

    /// Resting orders on one side, best first.
    pub fn get_book(env: Env, side: Side) -> Vec<Order> {
        let mut out = Vec::new(&env);
        for id in Self::book(&env, side).iter() {
            if let Ok(order) = Self::load(&env, id) {
                out.push_back(order);
            }
        }
        out
    }

    /// Best bid price, if any.
    pub fn best_bid(env: Env) -> Option<u128> {
        Self::best(&env, Side::Buy)
    }

    /// Best ask price, if any.
    pub fn best_ask(env: Env) -> Option<u128> {
        Self::best(&env, Side::Sell)
    }

    pub fn get_market(env: Env) -> Result<Market, Error> {
        Self::market(&env)
    }

    // ── Internal ─────────────────────────────────────────────────────────────

    fn market(env: &Env) -> Result<Market, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Market)
            .ok_or(Error::NotInitialized)
    }

    fn load(env: &Env, id: u64) -> Result<Order, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Order(id))
            .ok_or(Error::OrderNotFound)
    }

    fn opposite(side: Side) -> Side {
        match side {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        }
    }

    fn book_key(side: Side) -> DataKey {
        match side {
            Side::Buy => DataKey::Bids,
            Side::Sell => DataKey::Asks,
        }
    }

    fn book(env: &Env, side: Side) -> Vec<u64> {
        env.storage()
            .instance()
            .get(&Self::book_key(side))
            .unwrap_or_else(|| Vec::new(env))
    }

    fn save_book(env: &Env, side: Side, book: &Vec<u64>) {
        env.storage().instance().set(&Self::book_key(side), book);
    }

    fn best(env: &Env, side: Side) -> Option<u128> {
        let id = Self::book(env, side).first()?;
        Self::load(env, id).ok().map(|o| o.price)
    }

    /// Whether a taker on `side` with limit `price` crosses a maker at `maker_price`.
    fn crosses(side: Side, price: u128, maker_price: u128) -> bool {
        match side {
            Side::Buy => price >= maker_price,
            Side::Sell => price <= maker_price,
        }
    }

    /// Whether `a` has priority over `b` on the same side: better price, or
    /// the same price and an earlier arrival sequence.
    fn ahead_of(a: &Order, b: &Order) -> bool {
        let better_price = match a.side {
            Side::Buy => a.price > b.price,
            Side::Sell => a.price < b.price,
        };
        better_price || (a.price == b.price && a.seq < b.seq)
    }

    /// Insert a resting order at its `(price, seq)` position.
    fn insert(env: &Env, order: &Order) -> Result<(), Error> {
        let mut book = Self::book(env, order.side);
        if book.len() >= MAX_BOOK_DEPTH {
            return Err(Error::BookFull);
        }
        let mut pos = book.len();
        for (i, id) in book.iter().enumerate() {
            let other = Self::load(env, id)?;
            if Self::ahead_of(order, &other) {
                pos = i as u32;
                break;
            }
        }
        book.insert(pos, order.id);
        Self::save_book(env, order.side, &book);
        Ok(())
    }

    /// Remove a resting order (already taken off its book list) and refund
    /// whatever escrow it still holds.
    fn close(env: &Env, market: &Market, order: &Order, dust: bool) -> Result<(), Error> {
        env.storage().persistent().remove(&DataKey::Order(order.id));
        if order.escrow > 0 {
            let escrow_token = match order.side {
                Side::Buy => &market.quote_token,
                Side::Sell => &market.base_token,
            };
            token::Client::new(env, escrow_token).transfer(
                &env.current_contract_address(),
                &order.trader,
                &Self::to_i128(order.escrow)?,
            );
        }
        if dust {
            env.events().publish(
                (symbol_short!("dust"), order.id),
                (order.remaining, order.escrow),
            );
        }
        Ok(())
    }

    fn div_ceil(n: u128, d: u128) -> u128 {
        n / d + if n % d == 0 { 0 } else { 1 }
    }

    fn to_i128(v: u128) -> Result<i128, Error> {
        i128::try_from(v).map_err(|_| Error::Overflow)
    }
}
