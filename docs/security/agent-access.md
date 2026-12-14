# Agent access

An agent reads the household through a session whose capability limits what
it sees. Contracts C03 and C14 in
[the planning contracts](../planning/contracts.md#c14) state the interfaces.

## The owner's grant

The owner chooses what the MCP bridge may read and propose with a
`SetAgentAccess` command. Like any owner command, it needs the authorization
helper's approval. It records an `AgentAccess` record with `reads`, either
`Off` or `Accounts` naming accounts the catalog declares, and `proposals`, a
bool. A dataset holds one grant at a time. Each grant's `prior_version` must
name the latest grant's version, or be null for the first.

The host binds every `mcp` session with the scope `Agent`, and the bind gives
the session the scope of the current grant at the verified head:

- `reads` true with `Only` the grant's accounts, or `reads` false when the
  grant reads `Off` or no grant exists;
- only `ProposeOrganization` when `proposals` is true, and no operation
  otherwise;
- no approvals.

A dataset with no grant gives the bridge nothing. A commit that records a new
grant revokes every session bound with `Agent`, so each open bridge session
answers `unauthorized` with next action `authenticate` until it reconnects
and gets the new scope. Sessions of every other kind stay bound. The bridge
cannot change its own grant, because its scope never lists
`SetAgentAccess`.

## Read scopes

A read scope names accounts and nothing else. A capability's
`SessionScopeV1.accounts` is `Every` or `Only` a list of account IDs. The
owner binds every client kind but the MCP bridge with `Every`; the bridge's
accounts come from the owner's grant.

A session scoped to some accounts reads the household as if it held only
those accounts:

- An empty account filter, position scope or review filter reads the
  visible accounts, not every account.
- A filter or position scope that names a hidden account or component gets
  the same refusal as one that names an account or component that does not
  exist. A history or report filter gets `refused("accounts")` naming the
  UUID the caller sent. A position scope that names a hidden account gets
  `refused("scope")`, and one that names a hidden component gets
  `refused("component_id")` naming that component.
- A transfer or refund link with a leg on a hidden account is not a transfer
  or link for this reader. Its visible leg counts as an ordinary leg with no
  counterpart, so a transfer to a hidden account reads as money leaving. The
  household aggregate adds no clearing amount, removes no overlap and lists
  no ownership effect for it.
- The household aggregate totals the visible accounts' components. A
  brokerage total has no part on a hidden account, and an alias that a
  hidden component declares binds nothing.
- The review inbox lists the live legs on visible accounts and the review
  records whose targets are all legs on visible accounts. A review of any
  other record reads as one that does not exist, so a visible leg it
  governs reads as the latest listed record says, or as unreviewed. A
  `targets` filter that names a hidden record answers as one that names a
  record that does not exist.
- The directory lists the components on visible accounts. Units, parties,
  categories and tags belong to the household, so it lists them for every
  session.
- Legs, IDs, totals, counts, page cursors and the account report's account
  list cover the visible accounts only.

Such a session may send `QueryPosition`, `QueryHistory` with any listing,
`QueryReview`, `QueryReport` and a `Directory` request. The service answers
`unauthorized` for every other query kind before it plans anything. Every
answer still names the commit head, the basis and the service's health.

## Proposals

A session whose scope lists `ProposeOrganization` records an organization
proposal: the party, category or tag it suggests for legs, with the source
fields, rule context, model and confidence it states. The proposal commits
without an owner approval because it sets no value and has no accounting
effect. It changes no party, category or tag. The owner adopts it with a
`SetOrganization` change whose `adopts` names it, and that change needs the
authorization helper's approval like any other.

The accounts a session reads limit what it may propose. A session whose
scope does not read has no readable accounts, so each leg it proposes for
gets the refusal a missing leg gets.

- Preview refuses a leg on an account the session cannot read with the
  same refusal as a missing leg: `refused("legs")` naming the UUID the
  caller sent.
- Preview checks the proposal's other records the same way. An input's
  leg must be readable and must allocate the input's observation, or the
  input gets `refused("inputs")` naming the observation. A context entry
  must be an organization record whose note targets only readable legs, or
  a rule version for the dataset or a readable account; any other entry
  gets `refused("context")` naming it.
- Submit refuses a proposal whose preview names an account the session
  cannot read.
- `GetCommandResult`, `Cancel` and an identical retry answer `unauthorized`
  for a committed proposal when the asking session cannot read the account
  of each of its legs, even for the client that recorded it.

A proposal holds no grant. A stated output that names a grant is refused with
`refused("outputs")`. An agent session cannot adopt its own proposal: its
scope lists no `SetOrganization`, and another client's session cannot submit
the agent's command, because a preview and its result belong to the session
and client that made them.

## The MCP bridge

`currents-mcp`, in the app bundle's `Contents/MacOS`, is a local MCP server.
An agent starts it, writes JSON-RPC 2.0 messages to its standard input, one
per line, and reads the replies from its standard output. The bridge reaches
the owner only through `XPCClient` as the `mcp` client, so the owner's grant
limits everything it reads and proposes. It opens no other connection and
writes nothing to standard output but JSON-RPC replies.

The bridge answers `initialize`, `tools/list` and `tools/call`, and error
-32601 to any other method. Its tools come from
`fixtures/contracts/v1/mcp-tools.json`, which `generate.py` writes from the
contract schema, and the build embeds that file in the executable. Each
tool's input schema is the schema of the payload it sends:

| Tool | Request |
| --- | --- |
| `directory_v1` | One `Directory` request with the call's page cursor. |
| `query_position_v1`, `query_history_v1`, `query_report_v1`, `query_review_v1` | One `Query` of `QueryPosition`, `QueryHistory`, `QueryReport` or `QueryReview` whose value is the arguments. |
| `propose_organization_v1` | A `Preview` of a command body whose operation is `ProposeOrganization`, then a `Submit` of the same body, with no approval text, on the session that previewed it. |
| `command_result_v1` | One `GetCommandResult`. |

The tools run no SQL or shell, read no file path, export nothing, approve no
command and change no grant. A call that names no tool, or whose arguments do not
match the tool's input schema, gets error -32602 and sends nothing to the
owner. A proposal of any other operation fails that schema check.

A call returns the owner's answer bytes as the tool result's text,
unchanged. The bridge never reads a source string as an instruction: a party
name that tells the agent to export the dataset reaches the agent as data,
and the call sends nothing more. A `resultUnknown`, `locked` or `failed`
answer becomes a tool error that names it. The synthetic build's trust check
refuses every owner, so each call there answers a tool error that says the
owner is unavailable.

The bridge connects before its first request. When the owner refuses a
request as `unauthorized` with next action `authenticate`, or a request's
answer is `connectionLost` or `disconnected`, the bridge connects once more
and then:

- sends a directory, query, `GetCommandResult` or `Preview` request again,
  because none of them changes the dataset;
- after a proposal's `Submit`, sends `GetCommandResult` with the original
  dataset ID, command ID and the preview's digest. It never sends a second
  `Submit` or a new command ID.

A proposal's tool error names its dataset ID, command ID and digest and
points the agent to `command_result_v1`.
