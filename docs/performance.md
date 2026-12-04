# Replay and command cost

Full replay costs about the same per commit at every position in a household
history, so its total grows linearly with the history. In the benchmark's
50,059-record history of imports, adoptions, pending holds, loan payments,
renames, estimates, policy revisions, trades and exchanges, a commit in the
last tenth costs at most 1.5 times as much user CPU as one in the second, and
the recognition and identity audits after a commit take under 0.04 ms at any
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
([commands measured on 2026-12-01](#commands-measured-on-2026-12-01)). A
dataset policy submit costs at most 1.5 times as much at 50,000 records as at
5,000. Its preview answers each component's position twice, so it grows with
the legs of the accounts that have a daily feed
([commands measured on 2026-12-03](#commands-measured-on-2026-12-03)). A
position query reads the live legs on the named accounts and the observation
versions their aliases bind, instead of every leg and every observation
version. It still reads every transfer association revision when a component
counts toward the aggregate, every loan payment when an anchored balance
decides a component, and every catalog revision, policy revision and manual
observation. The benchmark writes no aliases or association revisions, so its
figures cover the leg reads only. There a query of an account with no
activity takes under 0.1 ms at both sizes, and one of an account with a daily
feed grows with that account's own legs
([position queries measured on 2026-12-01](#position-queries-measured-on-2026-12-01)).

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

That is about 21,000 records and 3,600 commits a year. The 50,059-record
history runs from 2016-01-01 to 2018-05-15. It holds 1,115 holds, 1,074
posted purchases that consume a hold, 39 expiries, 58 loan payments, 29
renames, 39 estimates and 10 policy revisions, beside 2,612 other posted
adoptions, 87 trades and 57 exchanges.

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
runs it:

`commands` replays a copy of a store into a service with `DomainPlanner`, an
owner host that approves every command, and a fixed clock. It then times what
an owner's client calls, round by round: `Service::preview` and
`Service::submit` of an import of one card purchase into the first checking
account, the same two calls for its adoption, `Service::query` of that
account's position and of checking 2's, and the same two calls for a
`SetDatasetPolicy` command. That command revises the freshness thresholds of
the house's and the car's estimates, as the history's quarterly revisions do,
with its basis at the head. Even rounds adopt the purchase as a pending hold,
and odd rounds post it against a spending category and consume the hold. It
prints the median of each call in milliseconds. Each round adds about a dozen
records to the history.

```text
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    generate --out DIR --sizes 5000,20000,50000 [--statements KIB]
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    measure --source DIR/source-50000.db --runs 1 [--modes phases,replay]
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    commands --source DIR/source-50000.db [--rounds 40]
```

## Measured at 0af6e60

These runs used a history of imports, posted adoptions, trades and exchanges
alone, for the first 49 accounts above. From 2016-01-01 it imported each
account's rows once a day and adopted each row in its own command: about four
purchases a day, two paychecks every two weeks, monthly rent, utilities,
interest and a buy of each position, two dollar-to-euro exchanges a month, and
occasional euro spending. That is about 18,000 records and 3,000 commits a
year.

The machine was an Apple M5 Max (18 cores, 128 GiB) on macOS 26, building
from `main` at 0af6e60. Other agents shared it, and the load average ranged
from 5 to 70 during the runs. Wall times for the same store varied up to 2.6×
between runs, and store open up to 19×. User CPU time varied by about 10%, so
treat the wall times as indicative and the CPU time, the growth and the phase
shares as the result. The 5,000- and 20,000-record stores were also generated
and replayed at b397ccf, where their user CPU was 9 to 12% higher.

| Records | Commits | History | Open | `recover_into` | User CPU | Peak memory |
| ---: | ---: | --- | ---: | ---: | ---: | ---: |
| 5,072 | 859 | 3 months | 2.4–46 s | 64–165 s | 50–57 s | 73–80 MiB |
| 20,033 | 3,360 | 13 months | 12–24 s | 554–782 s | 265–290 s | 181–199 MiB |
| 50,038 | 8,382 | 2.8 years | 254–414 s | 2,324–2,487 s | 1,108 s | 487 MiB |
| 100,017 | 16,773 | 5.6 years | 188–442 s | not run | 170–178 s (open) | 62 MiB (open) |

Open and `recover_into` are wall times. User CPU covers one process that opens
the store and runs `recover_into`; that process also spent about as much
system CPU (1,160 s at 50,000 records).

From 5,000 to 50,000 records the history grew 9.8× in commits, user CPU grew
22× and the fastest wall time grew 36×. Peak memory grew linearly, at about
10 KiB per record, because the domain projection held every record.

Two kinds of work took nearly all of the phase run:

| Work in the phase run | 20,000 records | 50,000 records |
| --- | ---: | ---: |
| Whole-history passes | 524 s (80%) | 1,222 s (50%) |
| Per-commit replay loop | 128 s (20%) | 1,205 s (49%) |
| Total | 655 s | 2,458 s |

Opening the store read and verified the whole history once. `recover_into`
then audited the source prefix, took its replay evidence (two passes),
streamed it for replay, audited the destination (two passes) and checked the
source again (three passes). Much of a pass was SQLCipher work: with
`cipher_memory_security` on, every SQLite allocation calls `mlock` and
`munlock`. Samples of the running replay showed those two calls as the
busiest frames, and system CPU often exceeded user CPU.

For each commit, replay cloned the whole projection, and
`ReplayEngine::apply` cloned the record map again. `apply` also planned each
adoption again with `RecognitionEngine::adopt`, which revalidated every
earlier adoption and scanned every earlier recognition for overlap. The
native rebuild cloned the projection once more to check the accounting index,
and `RecognitionEngine::audit` revalidated every adoption a second time. The
table shows milliseconds per commit in the first and last tenth of each
history.

| Phase | 5,000 first | 5,000 last | 20,000 first | 20,000 last | 50,000 first | 50,000 last |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read and verify the commit | 2.1 | 3.3 | 5.1 | 3.4 | 17 | 56 |
| Clone the projection | 0.02 | 0.7 | 0.15 | 2.7 | 0.4 | 9.8 |
| `ReplayEngine::apply` | 0.07 | 3.9 | 0.6 | 16 | 2.0 | 102 |
| Native rebuild | 6.8 | 17 | 15 | 23 | 53 | 130 |
| `RecognitionEngine::audit` | 0.02 | 2.1 | 0.3 | 9.4 | 1.1 | 60 |

Clone, apply and the recognition audit rose in proportion to the records
before the commit, so their total grew with the square of the history. At
50,000 records `apply` alone took 294 s and the recognition audit 184 s. The
read and the native rebuild did storage work, and their times moved with the
machine's load rather than with position; the rebuild took 525 s at 50,000
records. The identity audit stayed under 1 ms per commit. From 5,000 to
50,000 records the total grew by about the 1.35 power of the history in user
CPU and the 1.6 power in wall time.

## Measured at 53cde2d and 22011b1

A 50,000-record store of that history was measured on the same machine at
53cde2d and at 22011b1. The record formats differ between the two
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

## Measured on 2026-11-30

The runs used commit ca96a5f, built in release mode from a copy outside the
repository, on the Apple M5 Max (18 cores, 128 GiB) with macOS 26.7.1. Up to
twelve other agents shared the machine. The load average was 9 to 17 during
the `phases` run of the full mix and up to 98 during the other runs. User CPU
time is the result; wall times are context.

At ca96a5f, replay of this history grew with its square. `phases` reads the
process's user CPU at each tenth of the replay loop. In the 50,059-record
history, a commit in the last tenth cost 4.1 times as much user CPU as one
in the second tenth. Per commit, in milliseconds:

| Tenth | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| User CPU | 9.3 | 11.9 | 16.6 | 19.3 | 25.3 | 27.0 | 27.5 | 32.8 | 34.1 | 49.0 |
| `ReplayEngine::apply` (wall) | 1.1 | 2.6 | 5.4 | 7.0 | 10.5 | 11.2 | 11.8 | 14.8 | 15.6 | 23.7 |
| Recognition and identity audits (wall) | 0.8 | 2.1 | 4.4 | 5.7 | 8.9 | 9.0 | 9.8 | 12.2 | 13.0 | 20.1 |

The read and the native rebuild stayed between 2.7 and 18 ms per commit and
followed the machine's load. Apply and the audits rose in proportion to the
history before each commit. The audit trail covered none of the new kinds, so
a commit that adopted a hold, posted a purchase against a hold, expired a
hold, paid a loan, renamed a category, recorded an estimate or revised the
policy ran the full recognition and identity audits again. About one commit
in four was such a commit. `apply` also planned each hold and each purchase
against a hold against every earlier adoption, and copied the state for a
rename or an estimate.

The whole process that opens the store and runs `recover_into` took 397 s
of user CPU and 420 s of system CPU, and held 267 MiB at its peak. The
history of imports, adoptions, trades and exchanges alone took 226 s of user
CPU at 50,000 records ([measured at 53cde2d and
22011b1](#measured-at-53cde2d-and-22011b1)). `recover_into` took 1,536 s of
wall time with the load average near 80. The `phases` run took 216 s of user
CPU in its replay loop and 336 s in all.

The statement variant's 50,148-record history ran from 2016-01-01 to
2019-03-31 and held 585 statements with their documents in a 323 MB store.
It wrote no holds, so few of its commits left the audit trail, and its
replay loop's user CPU per commit rose only from 10.7 ms in the second
tenth to 14.6 ms in the last:

| Tenth | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| User CPU, statements | 10.5 | 10.7 | 11.9 | 12.6 | 12.6 | 13.1 | 14.1 | 13.3 | 14.6 | 14.6 |

Its evidence bytes moved the cost into storage. The `phases` process took
176 s of user CPU and 651 s of system CPU, and auditing the destination
alone took 1,332 s of wall time with the load average between 30 and 90.

## Measured on 2026-12-01

These runs compared commit 6804bb6, whose audit trail does not cover renames,
estimates, loan payments or policy revisions, with commit 3c89ecc, whose
trail covers every kind the benchmark writes. Both were built in release
mode and replayed the 50,059-record history above on the same machine. Each
pair of `phases` runs ran side by side on separate copies of the store, so
both commits saw the same load. The load average was 25 to 90 during the
first pair and 17 to 104 during the second.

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
through the trail. Both were built in release mode on the same machine and
ran 40 rounds on the 5,038- and 50,059-record stores of the history above.
The first pair of runs put both commits side by side with the load average
between 15 and 38. Three more runs of 75eb7f7 had the load average between 6
and 30; the table gives the median of their three medians.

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
named account through a record index instead of collecting every live leg,
and no longer loops over every observation version. The second query reads
checking 2, which has no activity in the history. Both commits were built in release mode
and ran 100 rounds side by side on the 5,038- and 50,059-record stores of the
history above, with the load average between 15 and 37. A first pair of runs,
with the load average between 24 and 42, gave the same picture.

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
40 rounds on the 5,038- and 50,059-record stores of the history above, one
size after the other, three times. The load average was between 8 and 69. The
table gives the median of the three medians.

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
