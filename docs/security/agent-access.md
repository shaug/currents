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

- An empty account filter reads the visible accounts, not every account.
- A filter that names a hidden account gets the same refusal as one that
  names an account that does not exist: `refused("accounts")` naming the
  UUID the caller sent.
- A transfer or refund link with a leg on a hidden account is not a transfer
  or link for this reader. Its visible leg counts as an ordinary leg with no
  counterpart, so a transfer to a hidden account reads as money leaving.
- Legs, IDs, totals, counts, page cursors and the account report's account
  list cover the visible accounts only.

Such a session may send two query kinds: `QueryHistory` with the `Legs`
listing, and `QueryReport`. The service answers `unauthorized` for every other
query kind before it plans anything, and the host answers `unauthorized` for a
`Directory` request, which names accounts of every kind. Every answer still names the commit
head, the basis and the service's health.
