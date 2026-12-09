# Replay and command cost

At 630,000 records of the benchmark household, every timed query of a
component's position at the head answers within 20 ms at the 95th percentile,
under the 500 ms target in [technical design section 14](technical-design.md).
A command's preview and its submit each cost at most 1.5 times as much at
50,000 records as at 5,000, except the dataset policy preview, and a position
query runs no full recognition audit. The benchmark's `commands` mode measures
both bounds, and `crates/currents-service/tests/audit_fallbacks.rs` fails when
a routed command or a position read runs the full audit without a named
reason.

Full replay costs about the same per commit at every position in a household
history, so its total grows linearly with the history. `recover_into` replays
50,000 records in 68 s of user CPU with 153 MiB at its peak, and 630,000
records in 784 s with 1,396 MiB.

A correction revision, an association revision or a segment re-emission makes
every later commit run the full recognition or identity audit, so a history
that holds one replays in time that grows faster than the history
([complete frozen replay](replay.md)). The benchmark writes none of them.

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
the target at 630,002 records. Checking 0's query sums its legs, in 3.31 ms at
the median. SCA's query reads every trade, every association head and every
holdings snapshot, in 3.00 ms. Savings 0 and savings 1 each choose among about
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
an owner's client calls, round by round, for 40 rounds:

- `Service::preview` and `Service::submit` of an import of one card purchase
  into checking 0, of its adoption, of a `SetOccurrenceMatch` command that
  matches the adopted leg to an occurrence of checking 0's commitment, and of
  a `SetOrganization` command that puts a category on the adopted leg;
- `Service::query` of the position of six components at the head: checking 0,
  which receives each round's import; checking 2, which no activity touches;
  euro cash; SCA, the first position's quantity account; savings 0, with a
  daily balance and no anchor; and savings 1, with a daily balance and an
  opening anchor;
- `Service::query` of checking 0's position at the commit before the round's
  import, which copies the records and the accounting index through that
  commit;
- `Service::preview` and `Service::submit` of a `SetDatasetPolicy` command
  that revises the freshness thresholds of the house's and the car's
  estimates, as the history's quarterly revisions do.

Even rounds adopt the purchase as a pending hold, and odd rounds post it
against a spending category and consume the hold. An odd round's match is the
next version of the hold's match, which moved to the posted leg. Each submit's
result gives the head for the next command. `commands` prints each command's
median in milliseconds, and each query's median and nearest-rank 95th
percentile, the 38th of 40 sorted times.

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
| Checking 0 | 0.10 / 0.12 | 0.33 / 0.38 | 3.31 / 3.49 |
| Checking 2 | 0.06 / 0.06 | 0.06 / 0.07 | 0.21 / 0.26 |
| Euro cash | 0.06 / 0.06 | 0.09 / 0.10 | 0.82 / 0.91 |
| SCA | 0.07 / 0.08 | 0.27 / 0.29 | 3.00 / 3.16 |
| Savings 0 | 0.12 / 0.15 | 0.88 / 1.02 | 17.22 / 17.66 |
| Savings 1 | 0.13 / 0.15 | 0.84 / 1.01 | 17.56 / 18.29 |
| Checking 0 at the earlier commit | 2.96 / 3.28 | 31.25 / 33.34 | 419.63 / 425.16 |

Checking 2's query costs the same at 50,025 records as at 5,058, because no
activity touches checking 2. The query at the earlier commit copies the
records and the accounting index through that commit, so it grows with the
history.

### Commands

Median of 40 rounds, in milliseconds:

| Call | 5,058 records | 50,025 records | 630,002 records |
| --- | ---: | ---: | ---: |
| Import preview | 0.13 | 0.15 | 0.14 |
| Import submit | 4.36 | 4.60 | 4.54 |
| Adoption preview | 0.35 | 0.41 | 0.38 |
| Adoption submit | 5.60 | 5.89 | 5.97 |
| Match preview | 0.64 | 0.74 | 0.81 |
| Match submit | 2.27 | 2.35 | 2.38 |
| Category preview | 0.09 | 0.10 | 0.09 |
| Category submit | 2.19 | 2.26 | 2.31 |
| Policy preview | 1.20 | 6.24 | 121.85 |
| Policy submit | 2.58 | 3.41 | 11.05 |

Storage takes nearly all of each submit. The policy preview answers each of
the household's 55 components' positions twice, once under each policy, so it
grows with every account's legs and balances: it costs 5.2 times as much at
50,025 records as at 5,058.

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
