# Positions: loans and manual observations

These files are synthetic input for the CUR-024 tests in
`crates/currents-domain/tests/cur_024.rs`.

## Manual observations

`manual.json` declares two external USD components and one owner observation
of each.

- House H is an asset with catalog ownership share 1/2.
- Family loan L is a liability with catalog ownership share 1.

Each observation names its component, its amount in the source's convention,
its civil as-of date, the method behind it and the owner's stated ownership
share. A share is either `[numerator, denominator]` or `"Unknown"`.

- `house_appraisal`: H is worth 400,000.00 as of 2026-06-30 by a synthetic
  appraisal, at share 1/2.
- `family_loan_owed`: 4,000.00 is owed on L as of 2026-06-30. A liability's
  amount is the positive amount owed. The owner does not know the share.

Both observations leave their evidence empty, and neither posts.

## Position selection

`selection` holds the data for the position selection tests. Those tests
declare H and L at share 1, the `share` value, so every share in them is 1.
Checking account C is the shared synthetic checking account. Its aliases bind
source balances from two synthetic connections, and its anchor is the
`checking` opening of 10,000.00 at the end of 2026-10-31. Every query asks
for 2026-11-28.

- `house_appraisal`: H is worth 400,000.00 as of 2026-06-30.
  `house_threshold_seconds` is the owner's freshness threshold for H, 180
  days.
- `loan_owed_october` and `loan_owed_november`: 4,000.00 is owed on L as of
  2026-10-01, and 3,000.00 as of 2026-11-01.
- `checking_estimate`: the owner estimates C at 9,800.00 as of 2026-11-20.

Each observation states share 1 and leaves its evidence empty.

## Loan payments

`loan-payments.json` declares loan M, an external USD liability, and four
internal USD accounts: interest expense I and fee expense F, which are
`ExpenseFlow`, interest income G, which is `IncomeFlow`, and unresolved
payments U, which is `UnresolvedEquity`. Checking C is the recognition
fixture's external checking account. M's `lender_alias` is the ID its lender
reports it under.

- `openings`: M opens at 10,000.00 owed and C at 12,000.00, each at the end
  of 2026-10-31 from balance evidence. A liability's balance is the positive
  amount owed, so M's opening credits M against opening equity.
- `payment`: 1,000.00 leaves C on 2026-11-15. The owner splits it into
  principal 700.00 on M, interest 250.00 on I and a fee of 50.00 on F.
  `lender_principal_movement` is the lender's own row for the principal,
  which a payment may bind.
- `unknown_payment`: the same 1,000.00 payment when the owner does not know
  its split. Its principal on M and its interest on I are `Unknown`, and the
  unknown rest posts to U. In one variant the owner states the principal,
  `known_principal`, of 700.00.
- `lender_balance`: the lender reports a posted balance of 9,300.00 owed on M
  as of 2026-11-30.
- `interest_charge`: the lender charges 40.00 of interest to M on
  2026-11-20, and the owner adopts it as ordinary activity against I.
- `requested`: the date of every position read, 2026-11-28.

Movements are in journal sign: a payment out of C is negative, and a
movement that reduces what M owes is positive.
