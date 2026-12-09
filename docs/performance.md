# Replay and command cost

At 630,000 records of the benchmark household, every timed query of a
component's position at the head answers within 20 ms at the 95th percentile,
under the 500 ms target in [technical design section 14](technical-design.md).
The benchmark's `commands` mode checks the command bound for every operation a
client can send. It times all of them but two: `AdoptRuleValues`, which only
the service sends, and `AdoptInterpretation`, which the planner refuses. Each
timed operation's preview and its submit cost at most 1.5 times as much at
50,000 records as at 5,000, or less than 1 ms at both sizes, except six. The
dataset policy preview, the split correction, the recognition correction and
the segment replacement are the bound's listed exceptions. `AssociateLegs`
costs 5.5 times as much in its submit, because each association revision
makes the audit trail start over (#619). `SetRule` costs 7.2 times as much in
its preview, because it visits every leg in the history (#623). A position
query runs no full recognition audit, and
`crates/currents-service/tests/audit_fallbacks.rs` fails when a routed command
or a position read runs the full audit without a named reason.

Full replay costs about the same per commit at every position in a household
history, so its total grows linearly with the history. `recover_into` replays
50,000 records in 68 s of user CPU with 153 MiB at its peak, and 630,000
records in 784 s with 1,396 MiB.

A correction revision, an association revision or a segment re-emission makes
every later commit run the full recognition or identity audit, so a history
that holds one replays in time that grows faster than the history
([complete frozen replay](replay.md)). The generated history holds none of
them. `commands` writes association revisions only in its third and fourth
loops, and correction revisions only in its last.

## Position reads that grow with history

A position query of one component reads these records, and each read grows
with the records of its kind:

- the live legs on the component's account;
- the observation versions the component's aliases bind;
- every catalog revision, policy revision and manual observation;
- every transfer association revision, when the component counts toward the
  aggregate;
- every loan payment, when an anchored balance decides the component;
- every FX rate publication, when the component has a known amount in another
  currency than the reporting currency;
- every holdings snapshot, for a position's quantity account, and again with a
  sort by date when the query values a known quantity at the snapshots'
  prices;
- every trade and the current head of every association, for a position's
  quantity account;
- every import receipt, when a selected balance decides whether a transfer leg
  counts.

The query also builds and digests a Balance claim for each selected balance
before it checks for an anchor, and it selects among a component's balances by
comparing each with every other.

On the benchmark history, the reads the six timed queries run stay far under
the target at 630,002 records. Checking 0's query sums its legs, in 3.81 ms at
the median. SCA's query reads every trade, every association head and every
holdings snapshot, in 3.28 ms. Savings 0 and savings 1 each choose among about
5,170 daily balances, and savings 0's query builds a Balance claim for its
selected balance though it has no anchor; each takes under 18 ms at the
median. The timed queries never read the FX rates or the snapshot prices,
because euro cash and SCA have no balance, anchor or opening and so no known
amount to value. They never read the import receipts either, because the
history holds no transfers.

## The benchmark

`crates/currents-service/examples/replay_benchmark.rs` builds one synthetic
household history and copies the store each time it passes a size, so every
smaller store is a prefix of the larger ones. It gets each plan by calling the
domain engines directly and commits the plan through `Writer::commit`, so
replay verifies real content. A record is one authoritative row: an
observation, a parse product, a leg, an adoption, a recognition, a manifest, a
decision and so on.

The household has 55 accounts: 3 checking, 4 savings, 4 cards, brokerage
cash, a euro account, 3 security positions with their controls, 19 spending
and 2 income categories, the exchange, opening, unresolved, disposal and gain
controls, a house and a car, a mortgage and a car loan, and an interest
account for each loan. Savings 0 and savings 1 each declare an alias for their
import connection. From 2016-01-01 each account imports its rows once a day,
as a feed does, and the owner adopts each row in its own command: about four
purchases a day, two paychecks every two weeks, monthly utilities and
interest, a buy of each position and a sale of one share of one position each
month, two dollar-to-euro exchanges a month and occasional euro spending. The
other kinds come at these rates:

- Each day the household imports the day's euro rate in dollars, the broker's
  holdings snapshot of the three positions with a price for each, and a posted
  balance for savings 0 and savings 1. The owner never adopts the balances.
- On the first day, before any other activity, the owner opens savings 1 from
  its balance the day before. That opening anchors savings 1's balances.
  Savings 0 has no anchor.
- About half of the card purchases first arrive as a pending hold. A hold
  posts one to three days later, a quarter of them at a higher amount, as a
  tip does. About one hold in 25 never posts, and the owner expires it a week
  later.
- Each month the household pays the mortgage and the car loan from checking.
  Each payment splits into principal and interest by the loan's balance, and
  the car loan ends after about five years.
- Each month the owner renames a spending category and records an estimate of
  the house's value.
- Each quarter the owner records an estimate of the car's value and revises
  the freshness thresholds for both estimates.
- Before the first import, the owner sets a daily spending commitment of
  40 USD on each card and on checking 0 and 1. The owner matches each
  outgoing posted purchase on those accounts, and each hold, to that day's
  occurrence of its account's commitment, in one command each. When a hold
  posts, its match moves to the posted purchase's leg.
- After each command that writes legs, the owner puts one of three spending
  categories on each of its legs in one more command. Before the first
  import, the owner defines the categories, a dataset rule that sets the
  first one on every leg a synthetic row reports, and a standing grant for
  that rule on the cards. The owner's category replaces the rule's.

That is about 43,000 records and 8,600 commits a year. The 630,002-record
history runs from 2016-01-01 to 2030-02-27 in 124,581 commits. It holds 5,172
rate imports and 5,172 holdings snapshots, 10,344 savings balances, 510 buys
and 170 sales, one opening, 6,949 holds, 16,145 other posted adoptions, 229
loan payments and 340 exchanges. The 50,025-record store ends on 2017-02-26
and the 5,058-record store on 2016-02-11.

With `--statements KIB`, each account instead imports one statement a month:
a file of the month's rows, and a statement document of `KIB` kibibytes as
an inert text attachment. The owner adopts the month's rows when its
statement arrives. A statement lists only posted activity, so this variant
has no holds or expiries.

`replay` opens the store with `EncryptedStore::open` and runs
`Service::recover_into` into a fresh destination, as a host does for a full
replay. `open` only opens the store. `phases` repeats the replay with a timer
around each phase, and reads the process's user CPU time at each tenth of the
history. `measure` runs each mode in its own process under `/usr/bin/time` for
peak memory and CPU time. The benchmark is a release-mode example, not a
test, so CI never runs it.

`commands` replays a copy of a store into a service with `DomainPlanner`, an
owner host that approves every command, and a fixed clock. It then times what
an owner's client calls, round by round, for 40 rounds. It times all 30
operations a client can send, each through `Service::preview` and
`Service::submit`. One `match` in the benchmark names every operation: the 30
it times, `AdoptRuleValues`, which only the service sends, inside the submit of
the command whose legs its rule run reads, and `AdoptInterpretation`, which the
planner refuses. Each round:

- imports one card purchase into checking 0 (`PublishImport`), adopts it
  (`AdoptActivity`), matches the adopted leg to an occurrence of checking 0's
  commitment (`SetOccurrenceMatch`) and puts a category on it
  (`SetOrganization`);
- queries the position of six components at the head: checking 0, which
  receives each round's import; checking 2, which no activity touches; euro
  cash; SCA, the first position's quantity account; savings 0, with a daily
  balance and no anchor; and savings 1, with a daily balance and an opening
  anchor;
- queries checking 0's position at the commit before the round's import,
  which copies the records and the accounting index through that commit;
- revises the freshness thresholds of the house's and the car's estimates
  (`SetDatasetPolicy`), as the history's quarterly revisions do;
- expires a second hold that never posts (`ExpirePending`), records an
  estimate of the house (`RecordManualPosition`), pays the mortgage from
  checking 0 (`RecordLoanPayment`), exchanges 100 USD for 90 EUR
  (`RecordFxExchange`) and adds a daily spending commitment on checking 0
  (`SetCommitment`);
- declares a security of its own (`DeclareSecurity`), a quantity account for
  it (`SetAccountCatalog`) and a position on that account (`DeclarePosition`),
  buys two shares (`RecordTrade`), sells one and adopts the sale's basis
  (`AdoptDisposalBasis`), splits the security two for one
  (`RecordCorporateAction`) and corrects the split to three for one
  (`CorrectSplit`).

The rows those commands adopt, the hold the expiry ends, the security's
other accounts, its second position and its sale are imported or committed
untimed in the same round. After every round, `commands` defines a rule of
its own, untimed, and a second loop runs once for each round. It:

- revises one scenario that names checking 0's commitment (`SetScenario`) and
  one forecast assumption on checking 0 (`SetForecastAssumption`), runs a
  one-month forecast through that scenario and saves it (`SaveForecast`);
- flags the round's purchase for review (`SetReviewDisposition`);
- revises a dataset rule of the benchmark's own to set another category
  (`SetRule`) and grants the rule's new version on checking 0
  (`SetRuleGrant`). The rule's predicate matches no leg, so the rule run after
  each later owner commit adopts nothing. A grant's only later revision is its
  revocation, so each round grants anew; the earlier grants name superseded
  versions and cover no leg;
- records a Balance claim on savings 1's balance on the history's next to last
  day, untimed, and disputes it (`DisputeReconciliation`), then records one on
  its last day's balance (`EvaluateReconciliation`) and confirms it
  (`ConfirmReconciliation`). Only a proposed claim can be confirmed, and the
  last day's balance equals savings 1's anchored journal balance.

A third loop moves one share of each round's security to its second position
under a transfer family, committed untimed, and transfers the share's lots
(`TransferLots`). A lot transfer needs a family, and a family's association
revision turns on the identity audit after every later commit, so this loop
and the next come after the first two. The fourth loop times one more transfer
family per round (`AssociateLegs`).

A correction revision makes every later commit run every check in full, so a
last loop comes after all the others. Before it, `commands` declares one more
security, its quantity account, controls and position, and opens the quantity
account from a holdings snapshot that lists five shares. It also adopts one
more purchase on checking 0. Each round of the last loop imports a holdings
snapshot a day earlier that lists the same five shares, untimed, and replaces
the quantity account's segment with an opening from it
(`ReplaceAccountingSegment`). It then corrects the identity of the purchase's
current recognition (`CorrectRecognition`). A replacement opens from a balance
or a holding dated on its new cutoff, no later than the old one. The history's
savings balances all fall after savings 1's cutoff, and the service imports no
balance rows, so the replacement rounds use holdings snapshots.

Each round commits 46 times across the five loops, and the rule and the last
loop's setup commit 10 more times, so 40 rounds add 1,850 commits to the
store.

Even rounds adopt the purchase as a pending hold, and odd rounds post it
against a spending category and consume the hold. An odd round's match is the
next version of the hold's match, which moved to the posted leg. Each submit's
result gives the head for the next command. `commands` prints each timed
operation's preview and submit medians in milliseconds as
`<operation>_preview_ms=` and `<operation>_submit_ms=`, in snake case, and
each query's median and nearest-rank 95th percentile, the 38th of 40 sorted
times.

```text
cargo build --release --locked -p currents-service --example replay_benchmark
target/release/examples/replay_benchmark generate --out DIR --sizes 5000,50000,630000 [--statements KIB]
target/release/examples/replay_benchmark commands --source DIR/source-50000.db [--rounds 40]
target/release/examples/replay_benchmark measure --source DIR/source-50000.db --runs 1 [--modes open,replay,phases]
```

## Figures

The figures below come from release builds of the benchmark, each run once on
an Apple M5 Max (18 cores, 128 GiB) with macOS 26, with no other build, test
or benchmark running. `recover_into` user CPU is the `replay` run's user CPU
less the `open` run's, because `replay` opens the store first.

### Position queries

Median and 95th percentile of 40 rounds, in milliseconds:

| Query | 5,058 records | 50,025 records | 630,002 records |
| --- | ---: | ---: | ---: |
| Checking 0 | 0.17 / 0.21 | 0.42 / 0.50 | 3.81 / 4.10 |
| Checking 2 | 0.07 / 0.08 | 0.08 / 0.12 | 0.29 / 0.35 |
| Euro cash | 0.07 / 0.09 | 0.12 / 0.16 | 0.89 / 0.98 |
| SCA | 0.10 / 0.13 | 0.33 / 0.37 | 3.28 / 3.45 |
| Savings 0 | 0.15 / 0.18 | 0.88 / 0.96 | 17.28 / 18.41 |
| Savings 1 | 0.15 / 0.16 | 0.86 / 0.99 | 17.74 / 18.66 |
| Checking 0 at the earlier commit | 4.12 / 5.37 | 31.86 / 33.96 | 416.79 / 448.59 |

Checking 2's query costs about the same at 50,025 records as at 5,058,
because no activity touches checking 2. The query at the earlier commit copies
the records and the accounting index through that commit, so it grows with the
history.

### Commands

Medians of 40 rounds, in milliseconds, at 5,058 / 50,025 / 630,002 records,
and the ratio of the 50,025-record median to the 5,058-record one:

| Operation | Preview | Ratio | Submit | Ratio |
| --- | ---: | ---: | ---: | ---: |
| `PublishImport` | 0.13 / 0.16 / 0.17 | 1.23 | 4.38 / 4.84 / 5.18 | 1.11 |
| `AdoptActivity` | 0.33 / 0.37 / 0.78 | 1.12 | 5.23 / 5.84 / 6.01 | 1.12 |
| `SetOccurrenceMatch` | 0.65 / 0.75 / 0.85 | 1.15 | 2.18 / 2.34 / 2.43 | 1.07 |
| `SetOrganization` | 0.08 / 0.10 / 0.10 | 1.25 | 2.06 / 2.20 / 2.36 | 1.07 |
| `SetDatasetPolicy` | 7.87 / 16.37 / 205.71 | 2.08 | 2.58 / 3.36 / 11.48 | 1.30 |
| `ExpirePending` | 0.08 / 0.08 / 0.08 | 1.00 | 2.15 / 2.30 / 2.43 | 1.07 |
| `RecordManualPosition` | 0.09 / 0.11 / 0.13 | 1.22 | 2.03 / 2.17 / 2.36 | 1.07 |
| `RecordLoanPayment` | 0.48 / 0.53 / 0.53 | 1.10 | 6.27 / 6.65 / 6.92 | 1.06 |
| `RecordFxExchange` | 0.56 / 0.61 / 0.62 | 1.09 | 7.18 / 7.64 / 7.96 | 1.06 |
| `SetCommitment` | 0.79 / 0.85 / 0.94 | 1.08 | 2.38 / 2.55 / 2.61 | 1.07 |
| `DeclareSecurity` | 0.12 / 0.14 / 0.14 | 1.17 | 2.96 / 3.20 / 3.31 | 1.08 |
| `SetAccountCatalog` | 0.14 / 0.15 / 0.15 | 1.07 | 3.33 / 3.56 / 3.72 | 1.07 |
| `DeclarePosition` | 0.10 / 0.12 / 0.22 | 1.20 | 2.09 / 2.18 / 2.43 | 1.04 |
| `RecordTrade` | 0.61 / 0.67 / 0.78 | 1.10 | 7.04 / 7.52 / 7.79 | 1.07 |
| `AdoptDisposalBasis` | 0.48 / 0.67 / 2.75 | 1.40 | 5.40 / 5.82 / 7.74 | 1.08 |
| `RecordCorporateAction` | 0.32 / 0.35 / 0.41 | 1.09 | 4.58 / 4.87 / 5.17 | 1.06 |
| `CorrectSplit` | 2.97 / 17.34 / 201.68 | 5.84 | 12.23 / 70.53 / 956.23 | 5.77 |
| `SetScenario` | 0.08 / 0.08 / 0.10 | 1.00 | 2.39 / 2.52 / 2.73 | 1.05 |
| `SetForecastAssumption` | 0.08 / 0.09 / 0.10 | 1.12 | 2.23 / 2.38 / 2.53 | 1.07 |
| `SaveForecast` | 1.21 / 1.41 / 4.06 | 1.17 | 7.81 / 8.06 / 8.60 | 1.03 |
| `SetReviewDisposition` | 0.06 / 0.07 / 0.07 | 1.17 | 2.07 / 2.32 / 2.76 | 1.12 |
| `SetRule` | 0.43 / 3.10 / 40.88 | 7.21 | 2.42 / 4.87 / 43.16 | 2.01 |
| `SetRuleGrant` | 0.07 / 0.08 / 0.11 | 1.14 | 2.02 / 2.21 / 2.52 | 1.09 |
| `DisputeReconciliation` | 0.06 / 0.07 / 0.12 | 1.17 | 1.96 / 2.23 / 3.68 | 1.14 |
| `EvaluateReconciliation` | 0.10 / 0.16 / 0.82 | 1.60 | 2.63 / 3.90 / 19.11 | 1.48 |
| `ConfirmReconciliation` | 0.07 / 0.11 / 0.67 | 1.57 | 1.95 / 2.31 / 4.30 | 1.18 |
| `TransferLots` | 0.51 / 0.80 / 4.16 | 1.57 | 5.26 / 6.01 / 10.36 | 1.14 |
| `AssociateLegs` | 1.26 / 2.00 / 12.71 | 1.59 | 14.71 / 80.59 / 1117.54 | 5.48 |
| `ReplaceAccountingSegment` | 16.12 / 110.05 / 1558.05 | 6.83 | 31.83 / 193.28 / 2742.17 | 6.07 |
| `CorrectRecognition` | 0.71 / 2.80 / 39.18 | 3.94 | 15.42 / 84.47 / 1207.83 | 5.48 |

Storage takes most of each submit. Six operations exceed the bound:

- The dataset policy preview answers each component's position twice, once
  under each policy, so it grows with every account's legs and balances. The
  rounds add six accounts each, so it also grows during the run.
- The split correction plans on a copy of the whole state, and its commit
  makes the audit trail start over with a full audit.
- `SetRule` visits every leg in the history to find the legs its rule
  matches, in its preview and again when its commit replays (#623). A
  revision of the household's rule, which matches most legs, would list
  each one it leaves alone in its answer.
- An `AssociateLegs` commit adds an association revision, which also makes
  the audit trail start over (#619). Its preview reads every recognition's
  lineage and every family's current revision.
- A segment replacement plans its new opening against a full recognition
  audit of every adoption.
- A recognition correction writes a correction revision, after which every
  commit runs every check in full.

### Replay

| Records | `recover_into` user CPU | Peak memory |
| --- | ---: | ---: |
| 50,025 | 67.7 s | 153 MiB |
| 630,002 | 783.5 s | 1,396 MiB |

In the `phases` run at 630,002 records, the per-commit loop takes 731.4 s:
122.9 s to read and verify each commit, 3.3 s in `ReplayEngine::apply`,
604.7 s to advance the accounting index and rebuild the destination, and 0.4 s
in the recognition and identity audits. Reading takes 16.8% of the loop. A
commit costs 3.2 ms of user CPU in the second tenth of the history and 3.3 ms
in the last, so the loop grows linearly with the history. After the loop, the
destination audit takes 170.4 s and the closing check of the source 280.7 s.

| Tenth | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| User CPU, ms per commit | 3.12 | 3.21 | 3.20 | 3.24 | 3.26 | 3.28 | 3.25 | 3.31 | 3.38 | 3.30 |
| Read, ms per commit | 0.96 | 0.97 | 0.96 | 0.99 | 0.99 | 0.99 | 0.98 | 1.01 | 1.04 | 1.00 |
| Apply, ms per commit | 0.021 | 0.023 | 0.023 | 0.025 | 0.026 | 0.028 | 0.027 | 0.030 | 0.033 | 0.030 |
