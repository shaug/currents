# Replay and command cost

At 630,000 records of the benchmark household, every timed query of a
component's position at the head answers within 20 ms at the 95th percentile,
under the 500 ms target in [technical design section 14](technical-design.md).
The benchmark's `commands` mode checks the command bound for every operation a
client can send. It times all of them but two: `AdoptRuleValues`, which only
the service sends, and `AdoptInterpretation`, which the planner refuses. Each
timed operation's preview and its submit cost at most 1.5 times as much at
50,000 records as at 5,000, or less than 1 ms at both sizes, except five. The
dataset policy preview, the split correction, the recognition correction and
the segment replacement are the bound's listed exceptions. `AssociateLegs`
costs 5.6 times as much in its submit, because each association revision
makes the audit trail start over (#619). A position query runs no full
recognition audit, and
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
the target at 630,037 records. Checking 0's query sums its legs, in 3.67 ms at
the median. Euro cash's query adds its legs to its opening and converts the
sum to dollars with the latest euro rate, which it finds by reading all 5,172
rate imports, in 3.50 ms. SCA's query reads every trade, every association
head and every holdings snapshot, then sorts the snapshots' 15,516 prices by
date to value its shares at the latest price, in 4.88 ms. Savings 0 and
savings 1 each choose among about 5,170 daily balances, and savings 0's query
builds a Balance claim for its selected balance though it has no anchor; each
takes under 18 ms at the median. The timed queries never read the import
receipts, because the history holds no transfers.

## The benchmark

`crates/currents-service/examples/replay_benchmark.rs` builds one synthetic
household history and copies the store each time it passes a size, so every
smaller store is a prefix of the larger ones. It gets each plan by calling the
domain engines directly and commits the plan through `Writer::commit`, so
replay verifies real content. A record is one authoritative row: an
observation, a parse product, a leg, an adoption, a recognition, a manifest, a
decision and so on.

The household has 56 accounts: 3 checking, 4 savings, 4 cards, brokerage
cash, a euro account, 3 security positions with their controls, 19 spending
and 2 income categories, the exchange, unresolved, disposal and gain
controls, an opening control for each currency, a house and a car, a mortgage
and a car loan, and an interest account for each loan. Savings 0 and
savings 1 each declare an alias for their import connection. From 2016-01-01
each account imports its rows once a day, as a feed does, and the owner adopts
each row in its own command: about four purchases a day, two paychecks every
two weeks, monthly utilities and interest, a buy of each position and a sale
of one share of one position each month, two dollar-to-euro exchanges a month
and occasional euro spending. The other kinds come at these rates:

- Each day the household imports the day's euro rate in dollars, the broker's
  holdings snapshot of the three positions with a price for each, and a posted
  balance for savings 0 and savings 1. The owner never adopts the balances.
- On the first day, before any other activity, the owner opens savings 1 and
  euro cash from their balances the day before, and each opening anchors its
  account's balances. The owner also opens SCA, the first position's
  quantity account, from a holdings snapshot of the day before that lists 10
  shares. SCA's query counts its shares from that opening. Savings 0 has no
  anchor.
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

That is about 43,000 records and 8,600 commits a year. The 630,037-record
history runs from 2016-01-01 to 2030-02-27 in 124,588 commits. It holds 5,172
rate imports and 5,172 holdings snapshots, 10,344 savings balances, 510 buys
and 170 sales, three openings, 6,949 holds, 16,145 other posted adoptions,
229 loan payments and 340 exchanges. The 50,060-record store ends on
2017-02-26 and the 5,093-record store on 2016-02-11.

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
  cash, whose query converts its euros to dollars with the latest euro rate;
  SCA, whose query values its shares at the latest snapshot price; savings
  0, with a daily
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

| Query | 5,093 records | 50,060 records | 630,037 records |
| --- | ---: | ---: | ---: |
| Checking 0 | 0.15 / 0.19 | 0.35 / 0.40 | 3.67 / 3.81 |
| Checking 2 | 0.06 / 0.08 | 0.07 / 0.09 | 0.26 / 0.32 |
| Euro cash | 0.11 / 0.13 | 0.30 / 0.33 | 3.50 / 3.71 |
| SCA | 0.12 / 0.14 | 0.33 / 0.38 | 4.88 / 5.42 |
| Savings 0 | 0.15 / 0.16 | 0.81 / 0.86 | 17.75 / 18.48 |
| Savings 1 | 0.15 / 0.16 | 0.80 / 0.85 | 17.78 / 18.73 |
| Checking 0 at the earlier commit | 3.80 / 5.06 | 31.36 / 33.01 | 422.30 / 441.24 |

Checking 2's query costs about the same at 50,060 records as at 5,093,
because no activity touches checking 2. The query at the earlier commit copies
the records and the accounting index through that commit, so it grows with the
history.

### Commands

Medians of 40 rounds, in milliseconds, at 5,093 / 50,060 / 630,037 records,
and the ratio of the 50,060-record median to the 5,093-record one:

| Operation | Preview | Ratio | Submit | Ratio |
| --- | ---: | ---: | ---: | ---: |
| `PublishImport` | 0.13 / 0.14 / 0.16 | 1.08 | 4.37 / 4.55 / 5.13 | 1.04 |
| `AdoptActivity` | 0.33 / 0.34 / 0.46 | 1.03 | 5.11 / 5.52 / 5.85 | 1.08 |
| `SetOccurrenceMatch` | 0.67 / 0.74 / 0.80 | 1.10 | 2.13 / 2.22 / 2.43 | 1.04 |
| `SetOrganization` | 0.08 / 0.09 / 0.09 | 1.12 | 2.05 / 2.12 / 2.41 | 1.03 |
| `SetDatasetPolicy` | 8.14 / 15.40 / 206.55 | 1.89 | 2.56 / 3.15 / 11.49 | 1.23 |
| `ExpirePending` | 0.08 / 0.08 / 0.08 | 1.00 | 2.16 / 2.22 / 2.49 | 1.03 |
| `RecordManualPosition` | 0.09 / 0.09 / 0.12 | 1.00 | 2.03 / 2.11 / 2.36 | 1.04 |
| `RecordLoanPayment` | 0.46 / 0.49 / 0.51 | 1.07 | 6.24 / 6.33 / 6.97 | 1.01 |
| `RecordFxExchange` | 0.55 / 0.58 / 0.61 | 1.05 | 7.25 / 7.35 / 7.93 | 1.01 |
| `SetCommitment` | 0.77 / 0.83 / 0.94 | 1.08 | 2.35 / 2.43 / 2.67 | 1.03 |
| `DeclareSecurity` | 0.12 / 0.12 / 0.13 | 1.00 | 2.94 / 3.04 / 3.34 | 1.03 |
| `SetAccountCatalog` | 0.13 / 0.14 / 0.14 | 1.08 | 3.32 / 3.45 / 3.81 | 1.04 |
| `DeclarePosition` | 0.10 / 0.10 / 0.21 | 1.00 | 2.09 / 2.10 / 2.42 | 1.00 |
| `RecordTrade` | 0.59 / 0.62 / 0.74 | 1.05 | 7.13 / 7.25 / 7.92 | 1.02 |
| `AdoptDisposalBasis` | 0.47 / 0.61 / 2.80 | 1.30 | 5.33 / 5.57 / 7.75 | 1.05 |
| `RecordCorporateAction` | 0.32 / 0.34 / 0.40 | 1.06 | 4.61 / 4.69 / 5.17 | 1.02 |
| `CorrectSplit` | 2.78 / 17.88 / 215.49 | 6.43 | 12.11 / 68.41 / 958.07 | 5.65 |
| `SetScenario` | 0.08 / 0.08 / 0.08 | 1.00 | 2.38 / 2.37 / 2.54 | 1.00 |
| `SetForecastAssumption` | 0.08 / 0.08 / 0.09 | 1.00 | 2.22 / 2.24 / 2.37 | 1.01 |
| `SaveForecast` | 1.21 / 1.34 / 3.44 | 1.11 | 7.90 / 7.80 / 8.02 | 0.99 |
| `SetReviewDisposition` | 0.06 / 0.06 / 0.06 | 1.00 | 2.12 / 2.08 / 2.25 | 0.98 |
| `SetRule` | 0.08 / 0.08 / 0.09 | 1.00 | 2.18 / 2.19 / 2.26 | 1.00 |
| `SetRuleGrant` | 0.07 / 0.07 / 0.07 | 1.00 | 2.03 / 2.02 / 2.17 | 1.00 |
| `DisputeReconciliation` | 0.06 / 0.06 / 0.08 | 1.00 | 1.94 / 2.10 / 3.39 | 1.08 |
| `EvaluateReconciliation` | 0.11 / 0.15 / 0.68 | 1.36 | 2.69 / 3.71 / 18.08 | 1.38 |
| `ConfirmReconciliation` | 0.07 / 0.11 / 0.60 | 1.57 | 1.98 / 2.14 / 3.92 | 1.08 |
| `TransferLots` | 0.51 / 0.74 / 3.68 | 1.45 | 5.20 / 5.60 / 8.50 | 1.08 |
| `AssociateLegs` | 1.20 / 1.89 / 12.08 | 1.57 | 14.93 / 84.18 / 1238.56 | 5.64 |
| `ReplaceAccountingSegment` | 15.89 / 114.51 / 1688.88 | 7.21 | 31.48 / 201.43 / 2972.23 | 6.40 |
| `CorrectRecognition` | 0.66 / 2.52 / 37.55 | 3.82 | 15.17 / 87.35 / 1306.39 | 5.76 |

The `SetRule` rounds revise a rule of the benchmark's own, which matches no
leg. In one run on the 630,037-record history, a revision of the household's
own rule previewed in 110.9 ms and submitted in 111.4 ms. That rule matches
32,052 legs and the owner holds the category on each, so the preview counts
all 32,052 skipped legs and lists the first 1,000. Storage takes most of each
submit. Five operations exceed the
bound:

- The dataset policy preview answers each component's position twice, once
  under each policy, so it grows with every account's legs and balances. The
  rounds add six accounts each, so it also grows during the run.
- The split correction plans on a copy of the whole state, and its commit
  makes the audit trail start over with a full audit.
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
