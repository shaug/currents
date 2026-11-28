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

## Owned shares

`ownership` holds the data for the owned-share tests. Those tests keep each
component's catalog share from `components`, so house H is owned 1/2.
Checking account C, owned 1/1, holds 10,000.00 at the end of the `cutoff`,
2026-10-31, as in `selection`. Each savings account opens at `opening` at the
end of `opened` and holds `anchor` at the end of the cutoff:

- `J`: synthetic joint savings, owned 1/2, opens at 4,000.00 on the cutoff.
- `B`: synthetic savings, owned 1/1, holds zero at the cutoff. An opening
  never posts zero, so B opens at 100.00 on 2026-10-30 and spends it on the
  cutoff.

`house_share_unknown` observes H at 400,000.00 as of 2026-06-30, and the
owner does not know the share. `transfer` moves 1,000.00 from C to J on
2026-11-10, and in a separate test world from C to B. The tests read
positions on the day `before` it, 2026-11-09, and on the day `after` it,
2026-11-12.
