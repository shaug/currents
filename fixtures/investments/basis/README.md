# Synthetic basis inputs

The CUR-022 basis tests in `crates/currents-domain/tests/lot_basis.rs` import
these files. Every account, security and amount in them is invented. The
hand-computed results are in `tests/oracles/investments/`.

Position P links SECA (native code `SCA`, exponent 4), quantity account Q
(ID ending `6100`) and carrying account K in USD. Cash account B holds the
USD rows. Both CSV files use the `SyntheticCsv` import profile:
`cash-b.csv` holds USD rows on B and `quantity-q.csv` SECA rows on Q. Rows
with the same `original_id` are the two sides of one trade. Each test
commits only the trades its scenario names.

| Row              | Cash on B | Quantity on Q | Date       | Scenario                            |
| ---------------- | --------- | ------------- | ---------- | ----------------------------------- |
| `fifo-buy-1`     | −30.00    | +0.30         | 2026-02-02 | fractional FIFO                     |
| `fifo-buy-2`     | −24.00    | +0.20         | 2026-02-09 | fractional FIFO                     |
| `fifo-sale`      | +52.50    | −0.35         | 2026-03-02 | fractional FIFO                     |
| `known-buy`      | −600.00   | +5            | 2026-03-02 | unknown cohort, future purchase     |
| `cohort-sale-3`  | +390.00   | −3            | 2026-04-01 | unknown cohort                      |
| `cohort-sale-12` | +1,560.00 | −12           | 2026-04-01 | unknown cohort                      |
| `early-sale`     | +330.00   | −3            | 2026-02-15 | future purchase                     |
| `plain-buy`      | −100.00   | +1            | 2026-05-01 | fees                                |
| `fee-sale`       | +115.00   | −1            | 2026-05-15 | fees: 120.00 less a 5.00 fee        |
| `fee-buy`        | −102.00   | +1            | 2026-05-01 | fees: 100.00 plus a 2.00 fee        |
| `uncosted-buy`   | none      | +1            | 2026-06-01 | a buy whose cash side is missing    |
| `uncosted-sale`  | +120.00   | −1            | 2026-06-15 | the sale of that buy                |
| `thirds-buy`     | −10.00    | +0.30         | 2026-07-01 | partial cents                       |
| `thirds-sale-1`  | +4.00     | −0.10         | 2026-07-02 | partial cents                       |
| `thirds-sale-2`  | +8.00     | −0.20         | 2026-07-03 | partial cents                       |
| `triples-buy`    | −100.00   | +3            | 2026-08-03 | adopted partial cents               |
| `triples-sale-1` | +40.00    | −1            | 2026-08-04 | adopted partial cents               |
| `triples-sale-2` | +40.00    | −1            | 2026-08-05 | adopted partial cents               |
| `triples-sale-3` | +40.00    | −1            | 2026-08-06 | adopted partial cents               |
| `late-buy`       | −375.00   | +3            | 2026-04-15 | explicit selection                  |
| `cohort-sale-4`  | +520.00   | −4            | 2026-05-01 | explicit selection, then FIFO       |
| `other-buy`      | −330.00   | +3            | 2026-03-02 | another position (P2)               |
| `fifo-sale-2`    | +13.00    | −0.10         | 2026-03-20 | trade corrections: a later sale     |
| `fifo-buy-3`     | −25.00    | +0.20         | 2026-04-01 | trade corrections: a buy after both |
| `transfer-buy-1` | −600.00   | +6            | 2026-02-02 | lot transfers                       |
| `transfer-buy-2` | −480.00   | +4            | 2026-03-02 | lot transfers                       |
| `y-early-sale`   | +220.00   | −2            | 2026-11-04 | lot transfers: P2 before arrival    |
| `y-sale`         | +250.00   | −2            | 2026-11-20 | lot transfers: P2 after arrival     |
| `backfill-buy`   | −540.00   | +6            | 2026-01-15 | quantity backfill                   |

The explicit selection test buys `other-buy` on position P2, which holds SECA
on its own quantity account Q2 (ID ending `6180`) and carrying account K2
(`6190`), so its quantity row moves Q2 rather than Q. The lot transfer tests
use P2 as account Y's position: the two `y-` sales move Q2, and a transfer
family moves SECA from Q to Q2 through clearing account T (`6280`). The
lot transfer correction test revises the cash row of `transfer-buy-1` to
−660.00.

The trade correction tests also revise two rows in the test itself: the cash
row of `fifo-buy-1` to −33.00 and the quantity row of `fifo-buy-2` to +0.25.
Each revision is a new observation version of the row.
The split tests declare SECA with exponent 0 instead and import
`split-cash-b.csv` and `split-quantity-q.csv` with the same profile.

| Row            | Cash on B | Quantity on Q | Date       | Scenario                             |
| -------------- | --------- | ------------- | ---------- | ------------------------------------ |
| `split-buy-1`  | −10.00    | +1            | 2026-02-02 | split                                |
| `split-buy-2`  | −26.00    | +2            | 2026-02-09 | split                                |
| `cash-in-lieu` | +7.00     | none          | 2026-03-02 | cash in lieu of 0.5 SECA after split |
| `split-sale`   | +30.00    | −2            | 2026-04-01 | sale after the split                 |

`holdings-q-2026-01-31.json` is a complete `SyntheticHoldings` snapshot of Q
that lists SECA 10. The unknown cohort test opens Q from it with cutoff
2026-01-31. `holdings-q-2025-12-31.json` is a complete snapshot of Q that lists
SECA 4. The quantity backfill tests replace Q's opening with one from it, with
cutoff 2025-12-31, and backfill `backfill-buy` as a trade.
`prices-2026-03-02.json` holds no positions and one price, SECA at 150 USD on
quantity basis 1, observed 2026-03-02. `prices-2026-04-30.json` holds no
positions and one price, SECA at 12.50 USD on quantity basis 2, observed
2026-04-30; the split correction test values P with it.
