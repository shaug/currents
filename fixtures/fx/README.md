# Synthetic currency exchange inputs

The CUR-023 tests in `crates/currents-domain/tests/cur_023.rs` import
`exchange-usd-eur.csv` and `rates-2026-11.json`, and
`crates/currents-acquisition/tests/cur_023_source.rs` parses the rates file.
Every account, quote, rate and amount in them is invented.

## Exchanges

The file uses the `SyntheticCsv` import profile, which takes one unit per
file, so the tests import its USD rows and its EUR rows separately. USD and
EUR both have exponent 2. USD rows are on cash account A and EUR rows are on
cash account E, both external assets. The exchange-control accounts XU (USD)
and XE (EUR) hold no rows.

Rows with the same `original_id` are the two sides of one exchange. The
quote is 0.9 EUR per USD, quoted at 2026-11-10T14:00Z by `synthetic-bank`,
unless the table says otherwise.

| Row            | USD on A | EUR on E | Date       | Use                                           |
| -------------- | -------- | -------- | ---------- | --------------------------------------------- |
| `exchange`     | −100.00  | +90.00   | 2026-11-10 | the exchange: exact 90.00, remainder 0        |
| `reciprocal`   |          | +111.11  | 2026-11-10 | a destination at the reciprocal quote         |
| `off-by-cent`  |          | +90.01   | 2026-11-10 | a destination one cent off the quote          |
| `half-cent`    | −100.05  | +90.04   | 2026-11-10 | exact 90.045 rounds half to even to 90.04     |
| `half-cent-up` |          | +90.05   | 2026-11-10 | 90.045 rounded away from even, refused        |
| `nickel`       | −100.00  | +91.25   | 2026-11-10 | 0.9123 gives 91.23; a 0.05 increment, 91.25   |
| `refund`       | +100.00  | −90.00   | 2026-11-10 | a positive source and a negative destination  |
| `early`        | −100.00  | +90.00   | 2026-11-01 | legs on A's supported opening cutoff, refused |

## Rates

`rates-2026-11.json` uses the `SyntheticRates` profile. Each rate prices one
unit of its base currency in its quote currency. `synthetic-bank` quotes every
rate to 4 decimal places.

| Base | Quote | Rate | Observed   |
| ---- | ----- | ---- | ---------- |
| EUR  | USD   | 1.08 | 2026-11-05 |
| EUR  | USD   | 1.10 | 2026-11-10 |
| EUR  | USD   | 1.12 | 2026-11-20 |
| USD  | EUR   | 0.9  | 2026-11-10 |
