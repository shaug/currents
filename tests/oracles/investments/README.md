# Investment basis oracles

`basis.json` holds the expected CUR-022 basis results, computed by hand from
the synthetic inputs in `fixtures/investments/basis/`. The CUR-022 tests in
`crates/currents-domain/tests/lot_basis.rs` read it and compare each engine
result with it. Amounts are decimal strings in USD or SECA. A remainder is
`[numerator, denominator]` in cents.

## Fractional FIFO (`fractional_fifo`, `unrealized`)

P buys 0.30 SECA for 30.00 on 2026-02-02 and 0.20 SECA for 24.00 on
2026-02-09, then sells 0.35 SECA for 52.50 on 2026-03-02.

- FIFO takes all of the first lot, 0.30 at 30.00, and 0.05 of the second.
- The second lot's share is 24.00 × 0.05 ÷ 0.20 = 6.00 exactly, so the
  remainder is 0.
- Cost is 30.00 + 6.00 = 36.00. Gross gain is 52.50 − 36.00 = 16.50. The
  fee is 0, so the net result is 16.50.
- The second lot keeps 0.15 at 24.00 − 6.00 = 18.00. Consumed and remaining
  costs sum to 36.00 + 18.00 = 54.00, the two buys' cost.
- At 150 USD on basis 1, the 0.15 remaining is worth 22.50, and 22.50 −
  18.00 = 4.50.

## Partial cents (`thirds`)

P buys 0.30 SECA for 10.00 on 2026-07-01, sells 0.10 on 2026-07-02 and 0.20
on 2026-07-03.

- The first sale's share is 1,000 cents × 0.10 ÷ 0.30 = 333⅓ cents. Half to
  even gives 3.33 and a remainder of 1/3 cent.
- The lot keeps 10.00 − 3.33 = 6.67. The second sale empties it and takes the
  exact 6.67, with no remainder. 3.33 + 6.67 = 10.00.

## Unknown cohort (`cohort_partial`)

A quantity opening of 10 SECA has cutoff 2026-01-31 and unknown cost and date.
P buys 5 SECA for 600.00 on 2026-03-02.

- A sale of 3 on 2026-04-01 takes 3 of the opening first, so its basis is
  unknown.
- A sale of 12 takes all 10 of the opening and then 2 of the buy. The known
  part is 2 at 600.00 × 2 ÷ 5 = 240.00, and 10 is unknown.

## Future purchase (`future_purchase`)

P sells 3 SECA on 2026-02-15 and buys 5 SECA for 600.00 on 2026-03-02. The
sale precedes every lot, so it takes nothing and the buy keeps 5 at 600.00.

## Fees (`fees`)

P buys 1 SECA for 100.00 with no fee and sells it for gross 120.00 with a
5.00 fee, receiving 115.00.

- Cost 100.00, gross gain 120.00 − 100.00 = 20.00, fees 5.00 and net
  result 20.00 − 5.00 = 15.00.
- A buy of 1 SECA for 100.00 plus a 2.00 fee pays 102.00, so its lot cost is
  102.00 with the fee counted once.

## Adoption postings (`fractional_adoption`, `fees_adoption`, `cohort_adoption`)

An adopted basis posts on the sale's dates. Debits are positive.

- The 0.35 SECA sale debits disposal clearing D with the gross proceeds,
  52.50, credits the carrying amount K with the cost, 36.00, and credits gain
  account G with the gross gain, 16.50. K keeps 54.00 − 36.00 = 18.00, and D
  returns to 0.
- The fee sale received 115.00 on B and posted its 5.00 fee to E. Adoption
  debits D with the gross 120.00, credits K with 100.00 and G with 20.00. It
  posts nothing to E or B, so the fee counts once.
- The sale of 12 after the unknown opening has a partial basis. Adoption
  debits D and credits K with the known 240.00 and posts no gain. K keeps
  600.00 − 240.00 = 360.00.

## Adopted partial cents (`triples`)

P buys 3 SECA for 100.00 on 2026-08-03 and sells 1 SECA for 40.00 on each of
2026-08-04, 2026-08-05 and 2026-08-06. Each sale is adopted before the next.

- The first sale's share is 10,000 cents × 1 ÷ 3 = 3,333⅓ cents. Half to even
  gives 33.33 and a remainder of +1/3 cent. The lot keeps 66.67.
- The second sale's share is 6,667 cents × 1 ÷ 2 = 3,333½ cents. Half to even
  gives 33.34 and a remainder of −1/2 cent. The lot keeps 33.33.
- The third sale empties the lot and takes the exact 33.33.
- 33.33 + 33.34 + 33.33 = 100.00, and the gains are 40.00 minus each cost:
  6.67, 6.66 and 6.67.

## Split and cash in lieu (`split`)

SECA has exponent 0. P buys 1 SECA for 10.00 on 2026-02-02 and 2 SECA for
26.00 on 2026-02-09. A 3-for-2 split on 2026-03-02 turns the 3 shares into
4.5: P keeps 4, and the 0.5 share is paid as 7.00 of cash in lieu.

- On 2026-03-01 the lots are 1 at 10.00 and 2 at 26.00.
- On 2026-03-02, before the cash in lieu's basis is adopted, they are
  1 × 3/2 = 1.5 at 10.00 and 2 × 3/2 = 3 at 26.00. The aggregate cost stays
  36.00.
- The cash in lieu takes 0.5 of the first lot FIFO. Its share is 1,000 cents ×
  0.5 ÷ 1.5 = 333⅓ cents, so 3.33 with a remainder of +1/3 cent. Its gain is
  7.00 − 3.33 = 3.67. Adoption debits D with 7.00 and credits K with 3.33 and
  G with 3.67. K keeps 36.00 − 3.33 = 32.67, in lots of 1 at 6.67 and 3 at
  26.00.
- A sale of 2 for 30.00 on 2026-04-01 empties the first lot at its exact 6.67
  and takes 1 of the second's 3. That share is 2,600 cents ÷ 3 = 866⅔ cents,
  so 8.67 with a remainder of −1/3 cent. Cost is 6.67 + 8.67 = 15.34 and the
  gain 30.00 − 15.34 = 14.66.

## Explicit selection (`explicit_choice`, `explicit_two_lots`, `explicit_then_fifo`)

The unknown cohort above sells 3 SECA for 390.00 on 2026-04-01, and the owner
names 3 of the 2026-03-02 lot instead of FIFO.

- Cost is 600.00 × 3 ÷ 5 = 360.00, and gross gain 390.00 − 360.00 = 30.00.
  Adoption debits D with 390.00, credits K with 360.00 and G with 30.00.
- The lot keeps 2 at 600.00 − 360.00 = 240.00, and the opening keeps all 10.
- P then buys 3 SECA for 375.00 on 2026-04-15 and sells 4 for 520.00 on
  2026-05-01. Naming the 2 the March lot has left and 2 of the April lot
  costs 240.00 + 375.00 × 2 ÷ 3 = 490.00, a gross gain of 30.00.
- Without the April buy, a FIFO sale of 4 on 2026-05-01 takes 4 of the
  opening's unknown cost first, so it has no basis. The opening keeps 6 and
  the March lot 2 at 240.00.

## Trade corrections (`cost_correction`, `date_correction`, `sale_correction`, `quantity_correction`)

Each scenario starts from the fractional FIFO trades with the 0.35 SECA sale
adopted: D +52.50, K −36.00 and G −16.50. A correction reverses that
allocation in its own commit.

- Cost: a revised cash row reports the first buy at 33.00. The reversal takes
  D back to −52.50, the sale's credited proceeds, and G to 0. K holds 33.00 +
  24.00 = 57.00. A fresh preview takes 0.30 at 33.00 and 0.05 of the second buy
  at 6.00, so the cost is 39.00 and the gain 52.50 − 39.00 = 13.50.
- Date: the second buy moves to 2026-01-26, so FIFO takes it first. The sale
  takes 0.20 at 24.00 and 0.15 of the first buy at 30.00 × 0.15 ÷ 0.30 =
  15.00. The cost is 39.00 and the gain 13.50.
- Sale: a revised cash row reports the sale's proceeds as 56.00. The sale's own
  allocation is reversed, so G is 0 and D holds the new proceeds, −56.00. The
  replacement sale previews the same lots, cost 36.00, and gains 56.00 − 36.00
  = 20.00. Adopting it again returns D to 0.
- Quantity: P also sells 0.10 SECA for 13.00 on 2026-03-20 and buys 0.20 SECA
  for 25.00 on 2026-04-01. The second sale takes 0.10 of the 0.15 left in the
  second buy, at 18.00 × 0.10 ÷ 0.15 = 12.00, and is adopted with D +13.00, K
  −12.00 and G −1.00. Before the correction K holds 30.00 + 24.00 + 25.00 −
  36.00 − 12.00 = 31.00 and G −17.50. A revised quantity row reports the
  second buy as 0.25 SECA for the same 24.00. Both sales are on or after its
  date, so both allocations are reversed: G is 0, K is 79.00 and D is −65.50.
  The first sale then takes 0.30 at 30.00 and 0.05 of 0.25 at 24.00 × 0.05 ÷
  0.25 = 4.80, cost 34.80 and gain 17.70. The second takes 0.10 of the 0.20
  left at 19.20, so 9.60, and gains 3.40. Moving the 2026-04-01 buy, which
  follows both sales, reverses neither.

## Lot transfers (`transfer`, `transfer_partial`, `transfer_correction`)

Account X's position P buys 6 SECA for 600.00 on 2026-02-02 and 4 SECA for
480.00 on 2026-03-02. A transfer family moves 10 SECA out of P's quantity
account on 2026-11-03 and into account Y's empty position P2 on 2026-11-05.

- The lot transfer moves both lots whole: 600.00 + 480.00 = 1,080.00. It
  debits P2's carrying account K2 and credits P's K with 1,080.00 on
  2026-11-03, so K holds 0. From 2026-11-05, P2 holds 6 acquired 2026-02-02
  at 600.00 and 4 acquired 2026-03-02 at 480.00.
- Moving 7 FIFO instead takes the 6 at 600.00 and 1 of the second lot at
  48,000 cents × 1 ÷ 4 = 12,000 cents, 120.00 with no remainder: 720.00 in
  all. P keeps 3 at 480.00 − 120.00 = 360.00.
- When P instead holds a 10-SECA opening of unknown cost and moves 5, the lot
  transfer moves no cost, and P2's lot of 5 has unknown cost and date.
- P2 sells 2 SECA for 250.00 on 2026-11-20. FIFO takes 2 of the 6 at
  600.00 × 2 ÷ 6 = 200.00, so the gross gain is 50.00. Adoption debits D
  with 250.00, credits K2 with 200.00 and G with 50.00.
- Correcting the first buy's cost to 660.00 reverses the lot transfer and
  that allocation: K holds 660.00 + 480.00 = 1,140.00, K2 and G hold 0. The
  lot transfer adopted again moves 1,140.00, and the sale then takes 2 at
  660.00 × 2 ÷ 6 = 220.00 and gains 30.00.

## Split correction (`split_correction`)

The split scenario above, with the cash in lieu adopted, the sale of 2 SECA on
2026-04-01 adopted and a holdings claim on Q through 2026-04-30. The owner
corrects the split's ratio to 2-for-1, effective the same day.

- Before the correction Q holds 3 + 1 − 2 = 2, K holds 36.00 − 3.33 − 15.34 =
  17.33, D holds 0 and G −18.33.
- One commit reverses the +1 adjustment, the cash in lieu and both
  allocations, and posts a new adjustment of 3 × 2 − 3 = +3. Q holds 3 + 3 − 2
  = 4 and K 36.00. G is 0, and D holds the sale's credited proceeds, −30.00.
  The 7.00 cash row is no longer recognized.
- On 2026-03-02 the lots are 1 × 2 = 2 at 10.00 and 2 × 2 = 4 at 26.00.
- A fresh preview of the sale empties the first lot: cost 10.00 and gain
  30.00 − 10.00 = 20.00.
- SECA keeps quantity basis 2, so a price of 12.50 USD on basis 2 values the 4
  shares at 50.00.

## Quantity backfill (`backfill`)

Q opens with 10 SECA at 2026-01-31, and P buys 5 SECA for 600.00 on
2026-03-02. A complete snapshot as of 2025-12-31 lists SECA 4, and P bought 6
SECA for 540.00 on 2026-01-15.

- The new opening alone leaves a residual of 4 − 10 = −6 SECA.
- With the backfilled buy, 4 + 6 = 10 matches the old opening. P holds 4 + 6 +
  5 = 15 SECA, and K holds 540.00 + 600.00 = 1,140.00.
- The lots are the cohort of 4 of unknown cost and date, then 6 at 540.00 from
  2026-01-15, then 5 at 600.00 from 2026-03-02.
- The sale of 12 on 2026-04-01 had a partial basis of 2 known at 240.00. After
  the backfill, FIFO takes the cohort's 4, the 6 at 540.00 and 2 of the March
  lot at 240.00: 8 known at 780.00 and 4 unknown.
- When P has moved the 5 March shares to P2 at 600.00 and P2 sells 2 of them
  for 250.00 on 2026-11-20, that sale's basis is 2 × 120.00 = 240.00 and its
  gross gain 10.00. The backfill reverses it and the lot transfer.

## Beancount input files

Each `.beancount` file is a hand-written Beancount journal of the cases it
names. Beancount books lots itself, so it states the same basis by an
independent route. The Currents tests do not read these files; `cur_050_2`
(#59) runs Beancount against them.

| File                          | Cases                                                                          |
| ----------------------------- | ------------------------------------------------------------------------------ |
| `fractional.beancount`        | `fractional_fifo`, `unrealized`, `fractional_adoption`                         |
| `thirds.beancount`            | `thirds`                                                                       |
| `cohort.beancount`            | `cohort_partial`, `cohort_adoption`                                            |
| `future-purchase.beancount`   | `future_purchase`                                                              |
| `fees.beancount`              | `fees`, `fees_adoption`                                                        |
| `triples.beancount`           | `triples`                                                                      |
| `explicit.beancount`          | `explicit_choice`, `explicit_then_fifo`                                        |
| `explicit-two-lots.beancount` | `explicit_two_lots`                                                            |
| `split.beancount`             | `split`                                                                        |
| `corrections.beancount`       | `cost_correction`, `date_correction`, `sale_correction`, `quantity_correction` |
| `transfer.beancount`          | `transfer`, `transfer_partial`, `transfer_correction`                          |
| `split-correction.beancount`  | `split_correction`                                                             |
| `backfill.beancount`          | `backfill`                                                                     |

The journals follow these conventions:

- Position P is `Assets:Broker:P`, booked FIFO, with each lot at its cost.
  Cash B, fee expense E and gain account G are `Assets:Cash:B`,
  `Expenses:Fees:E` and `Income:RealizedGain:G`. A sale's gain posting states
  the gross gain the case expects.
- Beancount has no unknown cost. Shares of unknown cost, the opening cohort
  and the shares a sale takes before any lot, are held without cost in their
  own account against `Equity:QuantityControl`. Their proceeds stay in
  `Equity:DisposalClearing:D`, as Currents keeps them in D.
- An explicit selection names each lot by its cost and date.
- Currents rounds a partly consumed lot's cost half to even to the cent;
  Beancount keeps the exact per-unit cost. A gain therefore differs from
  Beancount's exact gain by less than a cent, and `triples.beancount` allows
  one cent.
