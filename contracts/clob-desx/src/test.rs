#![cfg(test)]

extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Events, Ledger},
    token::{Client as TokenClient, StellarAssetClient},
    Address, Env, IntoVal, Symbol, TryFromVal, Val,
};

const MIN_FILL: u128 = 100;
const P: u128 = PRICE_SCALE; // price 1.0

struct T {
    env: Env,
    client: ClobDexContractClient<'static>,
    base: TokenClient<'static>,
    quote: TokenClient<'static>,
    base_sac: StellarAssetClient<'static>,
    quote_sac: StellarAssetClient<'static>,
}

impl T {
    fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        let base_id = env.register_stellar_asset_contract_v2(Address::generate(&env)).address();
        let quote_id = env.register_stellar_asset_contract_v2(Address::generate(&env)).address();
        let id = env.register_contract(None, ClobDexContract);
        let client = ClobDexContractClient::new(&env, &id);
        client.initialize(&admin, &base_id, &quote_id, &MIN_FILL);
        T {
            base: TokenClient::new(&env, &base_id),
            quote: TokenClient::new(&env, &quote_id),
            base_sac: StellarAssetClient::new(&env, &base_id),
            quote_sac: StellarAssetClient::new(&env, &quote_id),
            client,
            env,
        }
    }

    fn trader(&self) -> Address {
        let a = Address::generate(&self.env);
        self.base_sac.mint(&a, &1_000_000_000);
        self.quote_sac.mint(&a, &1_000_000_000);
        a
    }

    fn place(&self, who: &Address, side: Side, price: u128, amount: u128, t: OrderType) -> u64 {
        self.client.place_order(who, &side, &price, &amount, &t)
    }

    fn book(&self, side: Side) -> std::vec::Vec<Order> {
        self.client.get_book(&side).iter().collect()
    }

    /// Fill events of the order with arrival sequence `taker`:
    /// (maker_id, taker_seq, price, qty, quote, maker_seq).
    fn fills(&self, taker: u64) -> std::vec::Vec<(u64, u64, u128, u128, u128, u64)> {
        let fill = Symbol::new(&self.env, "fill");
        let mut out = std::vec::Vec::new();
        for (contract, topics, data) in self.env.events().all().iter() {
            if contract != self.client.address {
                continue;
            }
            let t0: Val = topics.get(0).unwrap();
            if Symbol::try_from_val(&self.env, &t0).ok() != Some(fill.clone()) {
                continue;
            }
            let maker_id: u64 = topics.get(1).unwrap().into_val(&self.env);
            let taker_seq: u64 = topics.get(2).unwrap().into_val(&self.env);
            if taker_seq != taker {
                continue;
            }
            let (price, qty, quote, maker_seq, data_taker_seq): (u128, u128, u128, u64, u64) =
                data.into_val(&self.env);
            assert_eq!(data_taker_seq, taker_seq);
            out.push((maker_id, taker_seq, price, qty, quote, maker_seq));
        }
        out
    }
}

// ── Basics ────────────────────────────────────────────────────────────────────

#[test]
fn rejects_orders_below_min_fill_and_zero_price() {
    let t = T::new();
    let a = t.trader();
    assert_eq!(
        t.client.try_place_order(&a, &Side::Buy, &P, &(MIN_FILL - 1), &OrderType::Limit),
        Err(Ok(Error::BelowMinFill))
    );
    assert_eq!(
        t.client.try_place_order(&a, &Side::Buy, &0, &MIN_FILL, &OrderType::Limit),
        Err(Ok(Error::InvalidPrice))
    );
}

#[test]
fn resting_orders_escrow_and_cancel_refunds() {
    let t = T::new();
    let a = t.trader();
    let q0 = t.quote.balance(&a);
    // Buy 1_000 at 1.5 → escrow 1_500 quote.
    let id = t.place(&a, Side::Buy, P * 3 / 2, 1_000, OrderType::Limit);
    assert_eq!(t.quote.balance(&a), q0 - 1_500);
    assert_eq!(t.client.get_order(&id).escrow, 1_500);
    assert_eq!(t.client.best_bid(), Some(P * 3 / 2));
    t.client.cancel_order(&a, &id);
    assert_eq!(t.quote.balance(&a), q0);
    assert_eq!(t.client.best_bid(), None);
    assert_eq!(t.client.try_get_order(&id), Err(Ok(Error::OrderNotFound)));
}

#[test]
fn only_owner_can_cancel() {
    let t = T::new();
    let a = t.trader();
    let b = t.trader();
    let id = t.place(&a, Side::Sell, P, 500, OrderType::Limit);
    assert_eq!(t.client.try_cancel_order(&b, &id), Err(Ok(Error::Unauthorized)));
}

#[test]
fn post_only_rejected_when_crossing() {
    let t = T::new();
    let a = t.trader();
    t.place(&a, Side::Sell, P, 500, OrderType::Limit);
    assert_eq!(
        t.client.try_place_order(&a, &Side::Buy, &P, &500, &OrderType::PostOnly),
        Err(Ok(Error::PostOnlyWouldCross))
    );
    t.place(&a, Side::Buy, P - 1, 500, OrderType::PostOnly);
}

// ── Price-time priority ───────────────────────────────────────────────────────

#[test]
fn equal_prices_fill_strictly_by_arrival_sequence() {
    let t = T::new();
    let (m1, m2, m3) = (t.trader(), t.trader(), t.trader());
    t.env.ledger().with_mut(|l| l.sequence_number = 10);
    let id1 = t.place(&m1, Side::Sell, P, 300, OrderType::Limit);
    t.env.ledger().with_mut(|l| l.sequence_number = 11);
    let id2 = t.place(&m2, Side::Sell, P, 300, OrderType::Limit);
    let id3 = t.place(&m3, Side::Sell, P, 300, OrderType::Limit);
    assert!(id1 < id2 && id2 < id3);
    assert_eq!(t.client.get_order(&id1).ledger, 10);
    assert_eq!(t.client.get_order(&id2).ledger, 11);

    let taker = t.trader();
    let tid = t.place(&taker, Side::Buy, P, 500, OrderType::IOC);
    let fills = t.fills(tid);
    assert_eq!(fills.len(), 2);
    assert_eq!((fills[0].0, fills[0].3, fills[0].5, fills[0].1), (id1, 300, id1, tid));
    assert_eq!((fills[1].0, fills[1].3, fills[1].5), (id2, 200, id2));
    // id2 keeps its place at the head of the queue, ahead of id3.
    let asks = t.book(Side::Sell);
    assert_eq!(asks.iter().map(|o| o.id).collect::<std::vec::Vec<_>>(), [id2, id3]);
    assert_eq!(asks[0].remaining, 100);
}

#[test]
fn better_price_beats_earlier_arrival() {
    let t = T::new();
    let a = t.trader();
    let early = t.place(&a, Side::Buy, P, 200, OrderType::Limit);
    let better = t.place(&a, Side::Buy, P + 1, 200, OrderType::Limit);
    let ids: std::vec::Vec<u64> = t.book(Side::Buy).iter().map(|o| o.id).collect();
    assert_eq!(ids, [better, early]);
}

// ── Dust elimination ──────────────────────────────────────────────────────────

#[test]
fn maker_residual_below_min_fill_is_cancelled_and_refunded() {
    let t = T::new();
    let maker = t.trader();
    let taker = t.trader();
    let b0 = t.base.balance(&maker);
    let ask = t.place(&maker, Side::Sell, P, 250, OrderType::Limit);
    // Taking 200 leaves 50 < MIN_FILL: auto-cancelled, 50 base refunded.
    t.place(&taker, Side::Buy, P, 200, OrderType::IOC);
    assert_eq!(t.client.try_get_order(&ask), Err(Ok(Error::OrderNotFound)));
    assert_eq!(t.base.balance(&maker), b0 - 200);
    assert!(t.book(Side::Sell).is_empty());
    assert_eq!(t.base.balance(&t.client.address), 0);
}

#[test]
fn taker_stops_before_a_dust_fill_and_does_not_rest_dust() {
    let t = T::new();
    let maker = t.trader();
    let taker = t.trader();
    t.place(&maker, Side::Sell, P, 1_000, OrderType::Limit);
    let q0 = t.quote.balance(&taker);
    // Limit buy of 1_050 against 1_000 available: 50 left is dust, not rested.
    let id = t.place(&taker, Side::Buy, P, 1_050, OrderType::Limit);
    assert_eq!(t.client.try_get_order(&id), Err(Ok(Error::OrderNotFound)));
    assert!(t.book(Side::Buy).is_empty());
    assert_eq!(t.quote.balance(&taker), q0 - 1_000);
}

// ── Rounding ──────────────────────────────────────────────────────────────────

#[test]
fn rounding_favors_the_maker_on_both_sides() {
    let t = T::new();
    // Price 1.0000001 → 101 * price = 101.0000101 quote.
    let price = P + 1;
    let seller = t.trader();
    let buyer = t.trader();
    let q_seller = t.quote.balance(&seller);
    t.place(&seller, Side::Sell, price, 101, OrderType::Limit);
    t.place(&buyer, Side::Buy, price, 101, OrderType::IOC);
    // Maker sells: taker pays the ceiling.
    assert_eq!(t.quote.balance(&seller), q_seller + 102);

    let bidder = t.trader();
    let hitter = t.trader();
    let q_bidder = t.quote.balance(&bidder);
    let q_hitter = t.quote.balance(&hitter);
    t.place(&bidder, Side::Buy, price, 101, OrderType::Limit);
    // Bid escrows the ceiling...
    assert_eq!(t.quote.balance(&bidder), q_bidder - 102);
    t.place(&hitter, Side::Sell, price, 101, OrderType::IOC);
    // ...the taker receives the floor, and the maker gets the difference back.
    assert_eq!(t.quote.balance(&hitter), q_hitter + 101);
    assert_eq!(t.quote.balance(&bidder), q_bidder - 101);
    assert_eq!(t.quote.balance(&t.client.address), 0);
}

#[test]
fn many_small_fills_never_overdraw_a_bid_escrow() {
    let t = T::new();
    let price = P + 3_333_333; // 1.3333333
    let bidder = t.trader();
    let id = t.place(&bidder, Side::Buy, price, 1_000, OrderType::Limit);
    let escrow0 = t.client.get_order(&id).escrow;
    let mut paid = 0u128;
    for _ in 0..9 {
        let s = t.trader();
        let q0 = t.quote.balance(&s);
        t.place(&s, Side::Sell, price, 100, OrderType::IOC);
        paid += (t.quote.balance(&s) - q0) as u128;
    }
    let left = t.client.get_order(&id);
    assert_eq!(left.remaining, 100);
    assert_eq!(left.escrow, escrow0 - paid);
    assert!(paid <= escrow0);
}

// ── Property tests ────────────────────────────────────────────────────────────

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
}

fn check_invariants(t: &T) {
    let bids = t.book(Side::Buy);
    let asks = t.book(Side::Sell);
    let mut quote_escrow = 0u128;
    let mut base_escrow = 0u128;
    for (book, side) in [(&bids, Side::Buy), (&asks, Side::Sell)] {
        for (i, o) in book.iter().enumerate() {
            assert_eq!(o.side, side);
            // No residual below the minimum stays open.
            assert!(o.remaining >= MIN_FILL, "dust order {} left open: {}", o.id, o.remaining);
            if i > 0 {
                let prev = &book[i - 1];
                let same_price_earlier = prev.price == o.price && prev.seq < o.seq;
                let ordered = match side {
                    Side::Buy => prev.price > o.price || same_price_earlier,
                    Side::Sell => prev.price < o.price || same_price_earlier,
                };
                assert!(ordered, "book out of (price, seq) order");
            }
            match side {
                Side::Buy => {
                    // Escrow always covers the floor-rounded cost of the rest.
                    assert!(o.escrow >= o.remaining * o.price / PRICE_SCALE);
                    quote_escrow += o.escrow;
                }
                Side::Sell => {
                    assert_eq!(o.escrow, o.remaining);
                    base_escrow += o.escrow;
                }
            }
        }
    }
    // Never a crossed book.
    if let (Some(b), Some(a)) = (bids.first(), asks.first()) {
        assert!(b.price < a.price, "crossed book");
    }
    // The contract holds exactly the escrow of resting orders.
    assert_eq!(t.base.balance(&t.client.address) as u128, base_escrow);
    assert_eq!(t.quote.balance(&t.client.address) as u128, quote_escrow);
}

fn check_fill_priority(fills: &[(u64, u64, u128, u128, u128, u64)], side: Side) {
    for w in fills.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        assert!(a.3 >= MIN_FILL && b.3 >= MIN_FILL, "dust fill");
        // Makers are consumed best price first, and by sequence at one price.
        let price_ok = match side {
            Side::Buy => a.2 <= b.2,  // taker buys: asks ascending
            Side::Sell => a.2 >= b.2, // taker sells: bids descending
        };
        assert!(price_ok, "fills out of price priority");
        if a.2 == b.2 {
            assert!(a.5 < b.5, "fills out of arrival order at equal price");
        }
    }
}

#[test]
fn property_randomized_arrivals_keep_book_fair_and_dust_free() {
    for seed in 1..=6u64 {
        let t = T::new();
        t.env.budget().reset_unlimited();
        let traders: std::vec::Vec<Address> = (0..6).map(|_| t.trader()).collect();
        let mut rng = Lcg(seed);
        let total_base0: i128 = traders.iter().map(|a| t.base.balance(a)).sum();
        let total_quote0: i128 = traders.iter().map(|a| t.quote.balance(a)).sum();
        let mut ledger = 1u32;
        for _ in 0..60 {
            if rng.range(0, 3) == 0 {
                ledger += 1;
                t.env.ledger().with_mut(|l| l.sequence_number = ledger);
            }
            let who = &traders[rng.range(0, 5) as usize];
            // Occasionally cancel one of this trader's resting orders.
            if rng.range(0, 9) == 0 {
                let mine = t
                    .book(Side::Buy)
                    .into_iter()
                    .chain(t.book(Side::Sell))
                    .find(|o| &o.trader == who);
                if let Some(o) = mine {
                    t.client.cancel_order(who, &o.id);
                    check_invariants(&t);
                    continue;
                }
            }
            let side = if rng.range(0, 1) == 0 { Side::Buy } else { Side::Sell };
            // Few distinct prices so equal-price queues form often.
            let level = rng.range(0, 4) as u128;
            let price = PRICE_SCALE * 9 / 10 + level * PRICE_SCALE / 20 + rng.range(0, 1) as u128;
            let amount = rng.range(MIN_FILL as u64, 900) as u128;
            let order_type = match rng.range(0, 5) {
                0 => OrderType::IOC,
                1 => OrderType::Market,
                2 => OrderType::PostOnly,
                _ => OrderType::Limit,
            };
            let result = t.client.try_place_order(who, &side, &price, &amount, &order_type);
            match result {
                Ok(Ok(id)) => check_fill_priority(&t.fills(id), side),
                Err(Ok(Error::PostOnlyWouldCross)) => assert_eq!(order_type, OrderType::PostOnly),
                other => panic!("unexpected result {:?}", other),
            }
            check_invariants(&t);
        }
        // Tokens are conserved: whatever traders lack sits in escrow.
        let total_base: i128 = traders.iter().map(|a| t.base.balance(a)).sum();
        let total_quote: i128 = traders.iter().map(|a| t.quote.balance(a)).sum();
        assert_eq!(total_base + t.base.balance(&t.client.address), total_base0);
        assert_eq!(total_quote + t.quote.balance(&t.client.address), total_quote0);
    }
}
