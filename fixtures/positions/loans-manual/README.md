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

Both observations leave their evidence empty. They post nothing and change no
position response.
