# Agent access

An agent reads the household through a session whose capability limits what
it sees. Contracts C03 and C14 in
[the planning contracts](../planning/contracts.md#c14) state the interfaces.

## Read scopes

A read scope names accounts and nothing else. A capability's
`SessionScopeV1.accounts` is `Every` or `Only` a list of account IDs. The
owner binds every client kind with `Every`.

A session scoped to some accounts reads the household as if it held only
those accounts:

- An empty account filter, position scope or review filter reads the
  visible accounts, not every account.
- A filter or position scope that names a hidden account or component gets
  the same refusal as one that names an account or component that does not
  exist. A history or report filter gets `refused("accounts")` naming the
  UUID the caller sent, and a position scope gets `refused("scope")`.
- A transfer or refund link with a leg on a hidden account is not a transfer
  or link for this reader. Its visible leg counts as an ordinary leg with no
  counterpart, so a transfer to a hidden account reads as money leaving. The
  household aggregate adds no clearing amount, removes no overlap and lists
  no ownership effect for it.
- The household aggregate totals the visible accounts' components. A
  brokerage total has no part on a hidden account, and an alias that a
  hidden component declares binds nothing.
- The review inbox lists the live legs on visible accounts and the review
  records that name no hidden account and no leg, component or observation
  on one. An observation is on a hidden account when a leg there allocates
  it or an alias of a component there binds it. A
  hidden review record reads as one that does not exist, so a visible leg
  it governs reads as the latest visible record says, or as unreviewed.
  A `targets` filter that names a hidden record answers as one that names
  a record that does not exist.
- The directory lists the components on visible accounts. Units, parties,
  categories and tags belong to the household, so it lists them for every
  session.
- Legs, IDs, totals, counts, page cursors and the account report's account
  list cover the visible accounts only.

Such a session may send `QueryPosition`, `QueryHistory` with any listing,
`QueryReview`, `QueryReport` and a `Directory` request. The service answers
`unauthorized` for every other query kind before it plans anything. Every
answer still names the commit head, the basis and the service's health.
