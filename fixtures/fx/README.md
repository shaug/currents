# Synthetic currency exchange inputs

The CUR-023 tests in `crates/currents-domain/tests/currency_exchange.rs` import
`exchange-usd-eur.csv`, `exchange-fees.csv`, `rates-2026-11.json` and the
valuation files, and `crates/currents-acquisition/tests/rate_sources.rs`
parses the rates file. Every account, quote, rate, price and amount in them is
invented.

## Exchanges

The files use the `SyntheticCsv` import profile, which takes one unit per
file, so the tests import the USD rows of both files together and the EUR
rows of both files together. USD and EUR both have exponent 2. USD rows are
on cash account A and EUR rows are on cash account E, both external assets.
The exchange-control accounts XU (USD) and XE (EUR) and the fee expense
accounts FU (USD) and FE (EUR) hold no rows.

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

`exchange-fees.csv` holds the rows for fees and unresolved exchanges. The
fees are 2.00 USD on the source side and 1.00 EUR on the destination side.

| Row               | USD on A | EUR on E | Date       | Use                                              |
| ----------------- | -------- | -------- | ---------- | ------------------------------------------------ |
| `source-fee`      | −102.00  |          | 2026-11-10 | 100.00 USD converted after a 2.00 USD fee        |
| `destination-fee` |          | +89.00   | 2026-11-10 | 90.00 EUR converted before a 1.00 EUR fee        |
| `fee-plug`        |          | +89.01   | 2026-11-10 | 90.01 EUR before the fee, one cent off, refused  |
| `mismatch`        |          | +91.00   | 2026-11-10 | one euro above the quote, kept as unresolved     |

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

## Household conversion

The household conversion tests in `currency_exchange.rs` write their rates files
inline, one row each, from the same `synthetic-bank` venue and connection.
Checking A reports 1,000.00 USD, savings S 250.00 USD and EU, cash account
E, 100.00 EUR, each as of 2026-11-10. The household reports in USD on
2026-11-30, evaluated at 2026-11-30T12:00Z, and the rates connection's
freshness threshold is 7 days unless a test says otherwise.

| Base | Quote | Rate                 | Observed   | Use                                    |
| ---- | ----- | -------------------- | ---------- | -------------------------------------- |
| EUR  | USD   | 1.10                 | 2026-11-29 | a fresh rate: EU converts to 110.00    |
| USD  | EUR   | 0.9                  | 2026-11-29 | the reverse pair, never inverted       |
| EUR  | USD   | 1.10                 | 2026-11-01 | a stale rate under the 7-day threshold |
| EUR  | USD   | 1.12                 | 2026-12-05 | observed after the requested date      |
| EUR  | USD   | 1.100000000000000001 | 2026-11-29 | 100.01 EUR times it needs scale 20     |

## Valuation

The valuation tests value cash accounts U (account A, USD) and V (account E,
EUR) and position P, which holds 10 SECA (exponent 0) on quantity basis 1, on
2026-11-30 in USD. `valuation-cash.csv` funds U and V on 2026-11-01:

| Row          | Amount   | Unit | Use                                  |
| ------------ | -------- | ---- | ------------------------------------ |
| `cash-u`     | 1,000.00 | USD  | U's balance                          |
| `cash-v`     | 100.00   | EUR  | V's balance                          |
| `cash-v-odd` | 100.01   | EUR  | V's balance for the rounding example |

`valuation-rate.json` prices EUR at 1.10 USD, observed 2026-11-29. A test
changes it to 1.1234, which converts 100.01 EUR to 112.351234 USD, rounded to
112.35 with remainder 0.001234.

Each price file is a `SyntheticHoldings` snapshot of SECA's quantity account
Q with one SECA price on basis 1 and no positions:

| File                         | Price     | Observed   |
| ---------------------------- | --------- | ---------- |
| `prices-usd-2026-11-20.json` | 22.00 USD | 2026-11-20 |
| `prices-usd-2026-11-28.json` | 21.00 USD | 2026-11-28 |
| `prices-eur-2026-11-28.json` | 20.00 EUR | 2026-11-28 |

## Holdings in the household

The holdings tests add position P's quantity account Q to the household
conversion tests' checking A and savings S, 1,250.00 USD together. Both
files are `SyntheticHoldings` snapshots of Q in USD that list 10 SECA:

| File                         | Market value | Price               | Use                       |
| ---------------------------- | ------------ | ------------------- | ------------------------- |
| `holdings-q-2026-10-31.json` | 240.00 USD   | none                | the evidence Q opens from |
| `holdings-q-2026-11-29.json` | 260.00 USD   | 25.00 USD, basis 1  | the latest snapshot       |

The tests edit the latest snapshot to drop its price or to report a market
value of 300.00 USD. Valued at 25.00 USD, Q adds 250.00 USD, and the market
value never counts. Without the USD price, `prices-eur-2026-11-28.json`
values Q at 200.00 EUR, which converts to 220.00 USD at a fresh 1.10 rate.
Brokerage total T lists cash part BC, which reports 100.00 USD, and Q as its
parts.
