# Perpetual Futures Funding Engine

Soroban vAMM engine that derives the mark price from virtual quote/base
reserves and compares it with an oracle-controlled index price every eight
hours.

## Funding

The per-period rate is the mark/index premium in basis points:

`(mark_price - index_price) * 10_000 / index_price`

Rates are capped to ±100 bps per interval. A positive rate means longs pay
shorts; a negative rate means shorts pay longs. Settlement is permissionless
and stores a cumulative funding index for position-accounting contracts.
Delayed settlement processes at most 21 periods per call, allowing safe,
repeatable catch-up without an unbounded transaction.

## API

- `initialize` sets the admin, oracle, reserves, and initial index price.
- `update_vamm_reserves` derives and records the mark price.
- `update_index_price` records the authenticated oracle price.
- `preview_funding_rate` returns the current capped premium.
- `settle_funding` accrues elapsed eight-hour periods.
- `get_market` and `get_funding` expose current state.

Prices use seven-decimal fixed-point precision (`10_000_000 = 1.0`). Contract
instance storage renews its TTL on every state access.

```sh
cargo test -p soroban-perpetuals
```

## Funding guard

- **Cap and deviation buffer.** The applied per-interval rate is clamped to
  the governance-set `max_rate_bps` (`set_funding_params`, at most 500 bps).
  The part of the raw premium above the cap is not charged; it accrues into
  `get_deviation_buffer` (bps x 1e6 per period).
- **Dual-source agreement.** Each index print also feeds a time-weighted
  average over the current interval (`twap_index_price`). A raw rate within
  `confirm_threshold_bps` applies from the spot index; a larger one applies
  only if spot and TWAP agree within `source_tolerance_bps`. Otherwise funding
  is frozen (`is_funding_frozen`) and nothing accrues.
- **Liquidation backstop.** Liquidations halt (`LiquidationsHalted`) while the
  mark/index deviation exceeds `critical_band_bps` (`liquidation_guard`), and
  at most `max_liquidations_per_ledger` run per ledger
  (`LiquidationLimitReached`). Funding keeps working.
- Events: `dev_band` (band 0 within threshold, 1 confirmed, 2 capped,
  3 frozen), `fund_cap` (raw, applied, excess) and `fund_frz` (spot, TWAP,
  disagreement).

Worst case, a position of notional `size` pays
`size * max_rate_bps * 3 / 10_000` per day.
