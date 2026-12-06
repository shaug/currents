# Replay and command cost

A command's preview and its submit each cost at most 1.5 times as much at
50,000 records of the benchmark household as at 5,000, and a position query
runs no full recognition audit. The benchmark's `commands` mode checks the
bound for imports, adoptions and owner category assignments, and
`crates/currents-service/tests/audit_fallbacks.rs` fails when a routed command
or a position read runs the full audit without a named reason.

Full replay costs about the same per commit at every position in a household
history, so its total grows linearly with the history. In the benchmark's
50,026-record history of imports, adoptions, pending holds, loan payments,
renames, estimates, policy revisions, trades, exchanges and owner category
assignments, a commit in the last tenth costs at most 1.5 times as much user
CPU as one in the second. The check of an organization commit reads only the
legs and fields it sets, so `ReplayEngine::apply` takes under 0.05 ms per
commit at any point in that history
([organization measured on 2026-12-05](#organization-measured-on-2026-12-05)).
The recognition and identity audits after a commit take under 0.04 ms at any
point in the history ([measured on 2026-12-01](#measured-on-2026-12-01)).
`recover_into` replays a 50,000-record history of imports, adoptions, trades
and exchanges in under 3 minutes of user CPU and holds 140 MiB at its peak
([measured at 53cde2d and 22011b1](#measured-at-53cde2d-and-22011b1)).

A correction revision, an association revision or a segment re-emission makes
every later commit run the full recognition or identity audit, so a history
that holds one replays in time that grows faster than the history
([complete frozen replay](replay.md)). The benchmark writes none of them.

After startup, a preview or a submit of an import or an adoption costs at most
1.3 times as much at 50,000 records as at 5,000
([commands measured on 2026-12-01](#commands-measured-on-2026-12-01)). An
owner category assignment's submit costs at most 1.1 times as much at 50,000
records as at 5,000, and its preview at most 1.4 times
([organization measured on 2026-12-05](#organization-measured-on-2026-12-05)). A
dataset policy submit costs at most 1.5 times as much at 50,000 records as at
5,000. Its preview answers each component's position twice, so it grows with
the legs of the accounts that have a daily feed
([commands measured on 2026-12-03](#commands-measured-on-2026-12-03)). An
occurrence match's preview and submit each cost at most 1.1 times as much at
50,000 records, with 2,238 matches, as at 5,000, with 213. The match reads
only the matches on its own leg, on the hold that leg replaced and on that
hold's posted legs
([matches measured on 2026-12-05](#matches-measured-on-2026-12-05)). A
position query reads the live legs on the named accounts and the observation
versions their aliases bind. It reads every transfer association revision when a component
counts toward the aggregate, every loan payment when an anchored balance
decides a component, and every catalog revision, policy revision and manual
observation. The benchmark writes no aliases or association revisions, so its
figures cover the leg reads only. There a query of an account with no
activity takes under 0.1 ms at both sizes, and one of an account with a daily
feed grows with that account's own legs
([position queries measured on 2026-12-01](#position-queries-measured-on-2026-12-01)).
A query at an earlier commit reads its pending adoptions from the trail too,
but it copies the records and the accounting index through that commit, so
it costs about 32 ms at 50,059 records
([earlier-basis queries measured on 2026-12-04](#earlier-basis-queries-measured-on-2026-12-04)).

## The benchmark

`crates/currents-service/examples/replay_benchmark.rs` builds one synthetic
household history and copies the store each time it passes a size, so every
smaller store is a prefix of the larger ones. It gets each plan by calling the
domain engines directly, the trade and exchange engines included, and commits
the plan through `Writer::commit`, so replay verifies real content. A record
is one authoritative row: an observation, a parse product, a leg, an
adoption, a recognition, a manifest, a decision and so on.

The household has 55 accounts: 3 checking, 4 savings, 4 cards, brokerage
cash, a euro account, 3 security positions with their controls, 19 spending
and 2 income categories, the exchange, opening, unresolved, disposal and gain
controls, a house and a car, a mortgage and a car loan, and an interest
account for each loan. From 2016-01-01 each account imports its rows once a
day, as a feed does, and the owner adopts each row in its own command: about
four purchases a day, two paychecks every two weeks, monthly utilities and
interest, a buy of each position each month, two dollar-to-euro exchanges a
month and occasional euro spending. The other kinds come at these rates:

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

That is about 31,000 records and 6,900 commits a year. The 50,048-record
history runs from 2016-01-01 to 2017-07-23. It holds 746 holds, 717 posted
purchases that consume a hold, 27 expiries, 38 loan payments, 19 renames, 26
estimates and 7 policy revisions, beside 1,719 other posted adoptions, 57
trades and 38 exchanges, 3,448 owner category assignments, 6 commitments and
2,238 occurrence matches. The 5,232-record store holds 213 matches.

The measurements before
[matches measured on 2026-12-05](#matches-measured-on-2026-12-05) ran
histories without commitments or matches.

With `--statements KIB`, each account instead imports one statement a month:
a file of the month's rows, and a statement document of `KIB` kibibytes as
an inert text attachment. The owner adopts the month's rows when its
statement arrives. A statement lists only posted activity, so this variant
has no holds or expiries.

`replay` opens the store with `EncryptedStore::open` and runs
`Service::recover_into` into a fresh destination, as a host does for a full
replay. `phases` repeats the same work with a timer around each phase, and
reads the process's user CPU time at each tenth of the history. `measure`
runs each mode in its own process under `/usr/bin/time` for peak memory and
CPU time. The benchmark is a release-mode example, not a test, so CI never
runs it.

`commands` replays a copy of a store into a service with `DomainPlanner`, an
owner host that approves every command, and a fixed clock. It then times what
an owner's client calls, round by round: `Service::preview` and
`Service::submit` of an import of one card purchase into the first checking
account, the same two calls for its adoption, `Service::query` of that
account's position and of checking 2's, `Service::query` of the first
account's position at the commit before the round's import, the same two calls
for a `SetOccurrenceMatch` command that matches the adopted leg to an
occurrence of checking 0's commitment, the same two calls
for a `SetOrganization` command that puts a category on the adopted leg, and
the same two calls for a `SetDatasetPolicy` command. That command revises the
freshness thresholds of the house's and the car's estimates, as the history's
quarterly revisions do, with its basis at the head. Even rounds adopt the
purchase as a pending hold, and odd rounds post it against a spending category
and consume the hold. An odd round's match is the next version of the
hold's match, which moved to the posted leg. It prints the
median of each call in milliseconds. Each round adds about 17 records to the
history.

```text
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    generate --out DIR --sizes 5000,20000,50000 [--statements KIB]
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    measure --source DIR/source-50000.db --runs 1 [--modes phases,replay]
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    commands --source DIR/source-50000.db [--rounds 40]
```

## Measured at 53cde2d and 22011b1

These runs used a history of imports, posted adoptions, trades and exchanges
alone, for the first 49 accounts above. From 2016-01-01 it imported each
account's rows once a day and adopted each row in its own command: about four
purchases a day, two paychecks every two weeks, monthly rent, utilities,
interest and a buy of each position, two dollar-to-euro exchanges a month, and
occasional euro spending. That is about 18,000 records and 3,000 commits a
year.

A 50,000-record store of that history was measured on an Apple M5 Max (18
cores, 128 GiB) with macOS 26, at 53cde2d and at 22011b1. The record formats differ between the two
commits, so the store was generated again for 22011b1; it holds the same
synthetic history. The load average was 30–55 for the 53cde2d runs and 15–22
for the 22011b1 runs, so compare user CPU.

| Measure | 53cde2d | 22011b1 |
| --- | ---: | ---: |
| User CPU, open and `recover_into` | 1,186 s | 226 s |
| User CPU, open alone | not measured | 64 s |
| `recover_into` wall time | 4,879 s | 296 s |
| Peak memory | 512 MiB | 140 MiB |

At 22011b1, `recover_into` alone took about 162 s of user CPU. At 20,000
records the same process took 297 s of user CPU at 53cde2d and 70 s at
22011b1.

Per commit, in milliseconds, in the second and last tenth of the history:

| Phase | 53cde2d, 2nd | 53cde2d, last | 22011b1, 2nd | 22011b1, last |
| --- | ---: | ---: | ---: | ---: |
| Read and verify the commit | 21 | 20 | 2.5 | 2.2 |
| Clone the projection | 1.9 | 9.2 | none | none |
| `ReplayEngine::apply` | 12 | 68 | 0.04 | 0.27 |
| Native rebuild | 72 | 69 | 8.2 | 7.4 |
| Recognition and identity audits | 5.2 | 44 | 0.009 | 0.007 |
| Clone, apply, rebuild and audits | 91 | 190 | 8.3 | 7.7 |

At 22011b1 the rebuild wrote each commit to the destination store, and its
time followed the machine's load more than the commit's position. Apply grew
a little, to 0.3 ms per commit at 50,000 records. The rest was storage work,
and it grew linearly: opening the store verified the history once (64 s of
user CPU at 50,000 records), recovery read it twice more, and replay wrote and
verified each commit in the destination.

## Measured on 2026-12-01

These runs compared commit 6804bb6, whose audit trail does not cover renames,
estimates, loan payments or policy revisions, with commit 3c89ecc, whose trail
covers every kind the benchmark writes. Both were built in release mode and
replayed the 50,059-record history above, without its organization commands,
on the same machine. Each pair of `phases` runs ran side by side on separate
copies of the store, so both commits saw the same load. The load average was
25 to 90 during the first pair and 17 to 104 during the second.

At both commits, a commit in the last tenth costs at most 1.5 times as much
user CPU as one in the second. User CPU per commit, in milliseconds:

| Tenth | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | Last / second |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 6804bb6, first pair | 5.2 | 5.7 | 5.8 | 8.2 | 6.3 | 7.2 | 8.2 | 8.9 | 9.2 | 8.6 | 1.50 |
| 3c89ecc, first pair | 5.2 | 5.6 | 5.7 | 7.9 | 5.9 | 6.7 | 7.4 | 7.7 | 8.2 | 7.9 | 1.42 |
| 6804bb6, second pair | 7.3 | 7.7 | 7.5 | 7.8 | 6.1 | 6.0 | 6.5 | 6.3 | 7.8 | 8.0 | 1.04 |
| 3c89ecc, second pair | 7.3 | 7.5 | 7.3 | 7.4 | 5.9 | 5.7 | 5.9 | 5.4 | 6.3 | 6.8 | 0.91 |

Reading the history and writing the destination take nearly all of that
time, and both follow the machine's load. `ReplayEngine::apply` takes under
0.12 ms per commit at both commits. The recognition and identity audits are
the only phase that grows with the history at 6804bb6: each rename, estimate,
loan payment and policy revision runs them in full, so they rise from 0.03 ms
per commit in the first tenth to between 1.4 and 2.5 ms in the last two. At
3c89ecc they stay between 0.01 and 0.04 ms, and the replay loop takes about
4.5 s less user CPU: 58.1 s instead of 62.6 s in the first pair, and 56.0 s
instead of 60.5 s in the second.

## Commands measured on 2026-12-01

These runs compared main at 298523b, with the `commands` mode added, and
commit 75eb7f7, whose service keeps its audit trail, never copies its
projection, and plans adoptions and expiries and answers position queries
through the trail. Both were built in release mode on the same machine and ran
40 rounds on the 5,038- and 50,059-record stores of the history above, without
its organization commands. The first pair of runs put both commits side by
side with the load average between 15 and 38. Three more runs of 75eb7f7 had
the load average between 6 and 30; the table gives the median of their three
medians.

| Median, ms | 298523b, 5,038 | 298523b, 50,059 | 75eb7f7, 5,038 | 75eb7f7, 50,059 | 75eb7f7, 50,059 / 5,038 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Import preview | 0.33 | 0.40 | 0.29 | 0.35 | 1.21 |
| Import submit | 16.67 | 84.71 | 8.43 | 9.55 | 1.13 |
| Adoption preview | 6.11 | 77.76 | 0.38 | 0.49 | 1.29 |
| Adoption submit | 17.50 | 90.15 | 11.02 | 11.67 | 1.06 |
| Position query | 4.29 | 60.49 | 0.19 | 2.15 | 11.3 |

At 298523b, every adoption preview and every position query audited every
adoption, and every submit copied the projection and audited every adoption
again before it moved the projection over its commit. Their cost grew five to
fourteen times with the history. At 75eb7f7, storage takes nearly all of a
submit, and the position query collects every live leg and reads every
observation version: in a sampled run at 50,059 records, `live_legs` took
about 60% of the query and `balances` about 20%.

## Position queries measured on 2026-12-01

These runs compared main at f5fd692, with the `commands` mode's second query
added, and commit 856ffd7, whose position query reads the live legs on each
named account through a record index instead of collecting every live leg, and
no longer loops over every observation version. The second query reads
checking 2, which has no activity in the history. Both commits were built in
release mode and ran 100 rounds side by side on the 5,038- and 50,059-record
stores of the history above, without its organization commands, with the load
average between 15 and 37. A first pair of runs, with the load average between
24 and 42, gave the same picture.

| Median, ms | f5fd692, 5,038 | f5fd692, 50,059 | 856ffd7, 5,038 | 856ffd7, 50,059 |
| --- | ---: | ---: | ---: | ---: |
| Checking 0 query | 0.38 | 3.10 | 0.19 | 0.64 |
| Checking 2 query | 0.21 | 2.26 | 0.06 | 0.08 |

At f5fd692 every query collected every live leg and looped over every
observation version, so even checking 2's query cost 11 times as much at
50,059 records as at 5,038. At 856ffd7 checking 2's query costs about the same
at both sizes. Checking 0's query grows 3.4 times, because its daily feed adds
legs to that account through the whole history, and the query sums them. What
checking 2's query still reads in full are the catalog revisions, policy
revisions and manual observations, which grow with the owner's monthly edits
rather than with imports.

## Commands measured on 2026-12-03

These runs measured commit cb98081, whose `commands` mode also previews and
submits a dataset policy revision in each round. That commit plans the
revision once and reads pending adoptions from the service's trail when it
answers each component's position for the preview. It also clears the policy
revision's commit with the trail. The commit was built in release mode and ran
40 rounds on the 5,038- and 50,059-record stores of the history above, without
its organization commands, one size after the other, three times. The load
average was between 8 and 69. The table gives the median of the three medians.

| Median, ms | 5,038 | 50,059 | 50,059 / 5,038 |
| --- | ---: | ---: | ---: |
| Import preview | 0.22 | 0.22 | 1.00 |
| Import submit | 10.83 | 6.72 | 0.62 |
| Adoption preview | 0.52 | 0.52 | 1.00 |
| Adoption submit | 11.75 | 7.69 | 0.65 |
| Checking 0 query | 0.18 | 0.60 | 3.33 |
| Checking 2 query | 0.07 | 0.08 | 1.14 |
| Policy preview | 1.63 | 5.77 | 3.54 |
| Policy submit | 6.02 | 4.50 | 0.75 |

The submits follow the machine's load more than the history's size. In the
quietest pair, with the load average near 9, a policy submit took 3.17 ms at
5,038 records and 4.50 ms at 50,059, 1.42 times as much. A policy preview
answers each of the household's 55 components twice, once under each policy,
and each answer sums that component's own legs. Its cost therefore grows with
the accounts that have a daily feed, as checking 0's query does. Neither the
preview nor the submit audits an earlier adoption.

## Earlier-basis queries measured on 2026-12-04

These runs compared commit 0f4071c1, whose `commands` mode also queries
checking 0's position at the commit before each round's import, and commit
70020096, whose service answers that query with the trail that
`AuditTrail::at` gives for the earlier commit. At 0f4071c1 the head's trail
does not describe the earlier state, so the query runs the full recognition
audit. Both commits were built in release mode and ran 40 rounds on the 5,038-
and 50,059-record stores of the history above, without its organization
commands, one run after the other, three times. The load average was between 5
and 71. The table gives the median of the three medians.

| Median, ms | 0f4071c1, 5,038 | 0f4071c1, 50,059 | 70020096, 5,038 | 70020096, 50,059 |
| --- | ---: | ---: | ---: | ---: |
| Checking 0 query | 0.11 | 0.53 | 0.11 | 0.55 |
| Checking 0 query at the earlier commit | 5.49 | 64.57 | 2.62 | 31.93 |

The trail halves the earlier-basis query at both sizes. The query at the head
takes about 0.55 ms at 50,059 records, so nearly all of the remaining 32 ms
goes to `DomainState::at`, which copies the records and the accounting index
through the earlier commit. That copy grows with the history, and so does the
query. The other calls of each round cost the same at both commits.

## Organization measured on 2026-12-05

These runs compared main at be6d7223, whose organization checks read every
recognition and every assignment in history, with commit 41129fc2, whose
checks read only the legs and fields each commit sets. Both were built in
release mode with the benchmark above, and both ran on the 5,087- and
50,026-record stores of the history above. Each `commands` run put both
commits side by side for 40 rounds, three times, with the load average
between 7 and 40. The table gives the median of the three medians.

| Median, ms | be6d7223, 5,087 | be6d7223, 50,026 | 41129fc2, 5,087 | 41129fc2, 50,026 | 41129fc2, 50,026 / 5,087 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Import preview | 0.15 | 0.19 | 0.15 | 0.20 | 1.33 |
| Import submit | 4.63 | 4.72 | 4.64 | 4.86 | 1.05 |
| Assignment preview | 0.27 | 2.54 | 0.11 | 0.15 | 1.36 |
| Assignment submit | 2.52 | 3.68 | 2.42 | 2.66 | 1.10 |

One pair of `phases` runs then replayed the 50,026-record store side by
side, with the load average between 7 and 23. User CPU and
`ReplayEngine::apply` per commit, in milliseconds:

| Tenth | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | Last / second |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| be6d7223, user CPU | 3.22 | 3.43 | 3.45 | 3.89 | 4.16 | 5.90 | 6.29 | 4.68 | 4.77 | 4.64 | 1.35 |
| 41129fc2, user CPU | 3.40 | 3.42 | 3.87 | 3.90 | 4.14 | 5.49 | 5.66 | 4.36 | 4.40 | 4.22 | 1.23 |
| be6d7223, apply | 0.036 | 0.071 | 0.101 | 0.135 | 0.217 | 0.353 | 0.418 | 0.328 | 0.390 | 0.450 | 6.34 |
| 41129fc2, apply | 0.023 | 0.024 | 0.023 | 0.023 | 0.032 | 0.046 | 0.046 | 0.030 | 0.032 | 0.033 | 1.38 |

At be6d7223, each assignment preview and each replayed organization commit
read every recognition and every assignment. The preview cost 9.4 times as
much at 50,026 records as at 5,087, and apply grew with the history. At
41129fc2, both read only the legs the change sets, and apply stays under
0.05 ms per commit. Storage takes nearly all of a submit at both commits, so
the submit grows less than the preview. The import preview grows by 0.05 ms at
both commits. The sixth and seventh tenths ran
during a rise in the machine's load, which slowed reading and the rebuild
for both commits alike.

## Matches measured on 2026-12-05

These runs compared main at 9c61fbbb, whose `MatchEngine::set` reads every
stored match, with commit 430e23bb, whose `set` reads only the matches on the
legs a new match can touch. Both were built in release mode with the
benchmark above, and both ran on the 5,232- and 50,048-record stores of the
history above, which hold 213 and 2,238 matches. Each `commands` run put both
commits side by side for 40 rounds, three times, with the load average
between 24 and 74. The table gives the median of the three medians.

| Median, ms | 9c61fbbb, 5,232 | 9c61fbbb, 50,048 | 430e23bb, 5,232 | 430e23bb, 50,048 | 430e23bb, 50,048 / 5,232 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Match preview | 1.01 | 3.74 | 0.80 | 0.86 | 1.08 |
| Match submit | 2.81 | 4.98 | 2.74 | 2.45 | 0.89 |

At 9c61fbbb, the match preview cost 3.7 times as much at 50,048 records as at
5,232, because `set` read all 2,238 matches. At 430e23bb, it reads the one or
two matches on the round's leg and its hold. Most of the remaining preview is
the read of the commitment's timezone bytes from the store: in an
instrumented run with the load average near 80, that read took 0.46 ms at
5,232 records and 0.90 ms at 50,048, and `set` took under 0.1 ms at both. That
read follows the machine's load, so a run during a load spike can exceed the
1.5 times bound. One earlier run at a load average of 35 measured 12.4 ms for
the preview at 50,048 records, and every submit in that run took five to seven
times as long as in the runs above.
