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
