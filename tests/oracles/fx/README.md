# Currency exchange oracles

`exchange.ledger` and `exchange.beancount` are hand-written Ledger and
Beancount journals for the CUR-023 exchange cases. `expected.json` holds the
balance each journal should produce, per account and unit, for each case
(`cases`) and for the whole journal (`after_journal`). The CUR-023 test
`cur_023_oracle_fixtures_match_engine` in
`crates/currents-domain/tests/currency_exchange.rs` builds each case through `FxEngine`,
freezes it, and compares the engine's balances with `expected.json`. It also
sums both journals' posting lines and compares them with the same file. Every
account, quote and amount is invented.

The core gate never runs `ledger` or `bean-check`. CUR-050 (`cur_050_2`) runs
them on these files and checks their balances against `expected.json`.

## Conventions

- Each transaction balances in USD and in EUR on its own, through one
  exchange-control account per currency, so neither tool needs or infers a
  price. Every posting states its amount and has no `@` or `@@` price.
- The quote is 0.9 EUR per USD, quoted at 2026-11-10T14:00Z by
  `synthetic-bank`. It appears only in comments, because a journal price
  would let a tool convert one currency into the other.
- Amounts have exactly two decimals. The CUR-023 test reads only this format:
  comment lines starting with `;`, Beancount `open` lines, a header
  `DATE * NAME` that names the case, and indented postings of an account, an
  amount and a unit.

| Journal account             | CUR-023 account | Unit |
| --------------------------- | --------------- | ---- |
| `Assets:Cash:A`             | cash A          | USD  |
| `Assets:Cash:E`             | cash E          | EUR  |
| `Equity:ExchangeControl:XU` | control XU      | USD  |
| `Equity:ExchangeControl:XE` | control XE      | EUR  |
| `Expenses:Fees:FU`          | fee expense FU  | USD  |
| `Expenses:Fees:FE`          | fee expense FE  | EUR  |

The rows come from `fixtures/fx/exchange-usd-eur.csv` and
`fixtures/fx/exchange-fees.csv`.

## Validated exchange (`validated`)

P pays 100.00 USD from A and receives 90.00 EUR on E.

- 100.00 × 0.9 = 90.00 EUR exactly, so the remainder is 0.
- XU takes +100.00 USD against A, and XE takes −90.00 EUR against E.

## Quantization (`half-cent`)

P pays 100.05 USD and receives 90.04 EUR.

- 100.05 × 0.9 = 90.045 EUR. Half to even at a 0.01 increment gives 90.04,
  and the remainder of 0.005 EUR posts nowhere.
- XU takes +100.05 USD and XE takes −90.04 EUR.

## Source fee (`source-fee`)

P pays 102.00 USD, of which 2.00 USD is a fee, and receives 90.00 EUR.

- 102.00 − 2.00 = 100.00 USD converts, and 100.00 × 0.9 = 90.00 EUR.
- XU takes +100.00 USD, FU takes the 2.00 USD fee once, and XE takes
  −90.00 EUR.

## Destination fee (`destination-fee`)

P pays 100.00 USD and receives 89.00 EUR after a 1.00 EUR fee.

- 100.00 × 0.9 = 90.00 EUR converts, and 90.00 − 1.00 = 89.00 EUR arrives.
- XU takes +100.00 USD, FE takes the 1.00 EUR fee once, and XE takes
  −90.00 EUR.

## Unresolved exchange (`unresolved`)

P pays 100.00 USD and receives 91.00 EUR, one euro above the quote. The owner
keeps the exchange unresolved with an explanation, and the engine claims no
rate.

- XU takes +100.00 USD and XE takes −91.00 EUR. The journals post the same
  amounts as for a validated exchange and state no rate.

## Whole journal (`after_journal`)

- A: −100.00 − 100.05 − 102.00 − 100.00 − 100.00 = −502.05 USD.
- XU: 100.00 + 100.05 + 100.00 + 100.00 + 100.00 = 500.05 USD. FU: 2.00 USD.
- E: 90.00 + 90.04 + 90.00 + 89.00 + 91.00 = 450.04 EUR.
- XE: −90.00 − 90.04 − 90.00 − 90.00 − 91.00 = −451.04 EUR. FE: 1.00 EUR.
- USD sums to −502.05 + 500.05 + 2.00 = 0, and EUR to
  450.04 − 451.04 + 1.00 = 0.
