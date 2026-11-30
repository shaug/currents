# Startup replay cost

Full startup replay of imports, adoptions, trades and exchanges now costs
about the same per commit at every position in the history, so its total
grows linearly. Corrections and associations still bring back the full audits;
see the end of [After #303](#after-303). `recover_into` replays a
50,000-record synthetic household in under 3 minutes of user CPU, down from
about 18 minutes, and holds 140 MiB at its peak instead of 512 MiB. See
[After #303](#after-303).

Before #303, full startup replay was too slow for a household history, and
its cost grew faster than the history. A synthetic household needed 1 to 3
minutes to replay 5,000 records, 9 to 13 minutes for 20,000 and about 40
minutes for 50,000. Fitted to those runs, a ten-year history of about
200,000 records would have taken between 3.5 and 9 hours. The decision was
to optimize; see [Decision](#decision). The sections up to the decision
record those measurements.

## What was measured

`crates/currents-service/examples/replay_benchmark.rs` builds one synthetic
household history and copies the store each time it passes a size, so every
smaller store is a prefix of the larger ones. Each command goes through
`Writer::commit` with a frozen plan from the same domain engines the service
planner calls: catalog, import publication, activity adoption, investment
trades and currency exchange. Replay therefore verifies real content. The
history holds only record kinds that current commands write, with no
superseded kinds or old versions.

The household has 49 accounts: 3 checking, 4 savings, 4 cards, brokerage cash,
a euro account, 3 security positions with their controls, 19 spending and 2
income categories, and the exchange, opening, unresolved, disposal and gain
controls. From 2016-01-01 it imports each account's rows once a day and
adopts each row in its own command: about four purchases a day, two
paychecks every two weeks, monthly rent, utilities, interest and a buy of each
position, two dollar-to-euro exchanges a month, and occasional euro spending.
That is about 18,000 records and 3,000 commits a year, so 200,000 records is
about ten years. A record is one authoritative row: an observation, a parse
product, a leg, an adoption, a recognition, a manifest, a decision and so on.

`replay` opens the store with `EncryptedStore::open` and runs
`Service::recover_into` into a fresh destination, as a host does at startup.
`phases` repeats the same work with a timer around each phase. `measure` runs
each mode in its own process under `/usr/bin/time` for peak memory and CPU
time. The benchmark is a release-mode example, not a test, so CI never runs it:

```text
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    generate --out DIR --sizes 5000,20000,50000
cargo run --release --locked -p currents-service --example replay_benchmark -- \
    measure --source DIR/source-20000.db --runs 2
```

The machine was an Apple M5 Max (18 cores, 128 GiB) on macOS 26, building
from `main` at 0af6e60. Other agents shared it, and the load average ranged
from 5 to 70 during the runs. Wall times for the same store varied up to 2.6×
between runs, and store open up to 19×. User CPU time varied by about 10%, so
treat the wall times as indicative and the CPU time, the growth and the phase
shares as the result. After #262 changed `Writer::commit`, the 5,000 and
20,000 stores were generated and replayed again on `main` at b397ccf; their
user CPU rose by 9 to 12% over the earlier runs.

## Results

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
22× and the fastest wall time grew 36×. Fitting `a·c + b·c²`, where `c` is the
number of commits, to the 5,000 and 50,000 runs gives:

- user CPU: `a` = 51 ms and `b` = 9.7 µs, which predicts 281 s at 20,000
  records (measured 265 s), about 1 hour at 100,000 and about 3.5 hours at
  200,000;
- wall time: `a` = 51 ms and `b` = 27 µs, which predicts 477 s at 20,000
  (measured 554 s), about 2.3 hours at 100,000 and about 9 hours at 200,000.

Neither curve is a firm prediction, but both put a ten-year replay in hours.

Peak memory grows linearly, at about 10 KiB per record, because the domain
projection holds every record. It is not a limit at household scale.

## Where the time goes

Two kinds of work dominate, and their shares shift as the history grows.

| Work in the phase run | 20,000 records | 50,000 records |
| --- | ---: | ---: |
| Whole-history passes | 524 s (80%) | 1,222 s (50%) |
| Per-commit replay loop | 128 s (20%) | 1,205 s (49%) |
| Total | 655 s | 2,458 s |

**Whole-history passes.** Opening the store reads and verifies the whole
history once. `recover_into` then audits the source prefix, takes its replay
evidence (two passes), streams it for replay, audits the destination (two
passes) and checks the source again (three passes). Each pass costs time in
proportion to the history. Much of a pass is SQLCipher work: with
`cipher_memory_security` on, every SQLite allocation calls `mlock` and
`munlock`. Samples of the running replay show those two calls as the busiest
frames, and system CPU often exceeds user CPU.

**Per-commit domain work that grows with history.** For each commit, replay
clones the whole projection, and `ReplayEngine::apply` clones the record map
again. `apply` also plans each adoption again with `RecognitionEngine::adopt`
against the prior state. That call revalidates every earlier adoption and
scans every earlier recognition for overlap. The native rebuild clones the
projection once more to check the accounting index before it writes the
commit to the destination. Then `RecognitionEngine::audit` revalidates every
adoption a second time. The table shows milliseconds per commit in the first
and last tenth of each history.

| Phase | 5,000 first | 5,000 last | 20,000 first | 20,000 last | 50,000 first | 50,000 last |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read and verify the commit | 2.1 | 3.3 | 5.1 | 3.4 | 17 | 56 |
| Clone the projection | 0.02 | 0.7 | 0.15 | 2.7 | 0.4 | 9.8 |
| `ReplayEngine::apply` | 0.07 | 3.9 | 0.6 | 16 | 2.0 | 102 |
| Native rebuild | 6.8 | 17 | 15 | 23 | 53 | 130 |
| `RecognitionEngine::audit` | 0.02 | 2.1 | 0.3 | 9.4 | 1.1 | 60 |

Clone, apply and the recognition audit rise steadily through every history,
in proportion to the records before the commit, so their total grows with the
square of the history. That confirms the review's claim for these phases. At
50,000 records `apply` alone took 294 s and the recognition audit 184 s. The
read and the native rebuild do storage work, and their times moved with the
machine's load rather than with position; the rebuild took 525 s at 50,000
records. The identity audit stayed under 1 ms per commit.

The whole-history passes grow only linearly, so from 5,000 to 50,000 records
the measured total grows by about the 1.35 power of the history in user CPU
and the 1.6 power in wall time. The
quadratic phases take a larger share at each size, and at ten years they
decide the cost.

Committing new work has the same problem. The benchmark's `generate` step
plans each command against the current projection and then moves the
projection over the new commit, as the service does after its own commits.
Before #262, that took 22 ms per commit in the first simulated year and
400 ms in the seventh.

## Decision

Optimize now. The design asks for full verification at startup
([technical design](technical-design.md), section 16), and a full replay
already takes 1 to 3 minutes at 5,000 records, three months of this
household. A useful limit for the current code would cover only a few months
of history, and a year already takes 9 to 13 minutes.

The work splits in two:

- Make the per-commit replay checks cost the same at every position, so full
  replay grows linearly. Apply each commit to the projection without cloning
  the whole state, and check each new adoption against an index rather than
  revalidating every earlier one, once rather than twice. The equivalence
  tests that the design requires for incremental checks still apply.
  None of this cost exists only to read old formats: #290 and #292 removed
  that code, and the overlap scan now guards the legs and allocations of
  current recognitions.
- Read and verify the source history once per recovery instead of about eight
  times, and audit the destination once.

Snapshots ([CUR-030](https://github.com/shaug/currents/issues/39)) will let
startup after a clean close replay only the commits since the snapshot. That
plan still requires a full replay to restore a backup or upgrade a store, and
a monthly full comparison, so snapshots do not replace this work. Query and
per-read cost is [#281](https://github.com/shaug/currents/issues/281).

## After #303

Three changes made replay linear:

- Recovery reads and verifies the source history twice, once while it
  replays and once to prove the source did not change, and audits the
  destination once (#308).
- Replay moves one projection over each commit in place instead of copying
  it, and the accounting index advances in place.
- The recognition and identity audits keep a trail of what the last audit
  established. A commit that writes only new IDs and only adds evidence,
  posted adoptions, trades, exchanges and their recognitions is checked
  against that trail instead of against every earlier adoption; any other
  commit gets the full audit. The trail also keeps the lookup tables that
  such commits never change, so plans stop scanning every record. Domain
  tests replay every admitted commit both ways and require the same state,
  the same error and the same trail ([replay](replay.md)).

The 50,000-record store was measured on the same machine with `main` at
53cde2d before and with all three changes after. #272 changed the record
formats in between, so the store was generated again for the runs after; it
holds the same synthetic history. The load average was 30–55 for the runs
before and 15–22 for the runs after, so compare user CPU.

| Measure | Before | After |
| --- | ---: | ---: |
| User CPU, open and `recover_into` | 1,186 s | 226 s |
| User CPU, open alone | not measured | 64 s |
| `recover_into` wall time | 4,879 s | 296 s |
| Peak memory | 512 MiB | 140 MiB |

`recover_into` alone therefore took about 162 s of user CPU. At 20,000
records the same process took 297 s of user CPU before and 70 s after.

Per commit, in milliseconds, in the second and last tenth of the history:

| Phase | Before, 2nd | Before, last | After, 2nd | After, last |
| --- | ---: | ---: | ---: | ---: |
| Read and verify the commit | 21 | 20 | 2.5 | 2.2 |
| Clone the projection | 1.9 | 9.2 | none | none |
| `ReplayEngine::apply` | 12 | 68 | 0.04 | 0.27 |
| Native rebuild | 72 | 69 | 8.2 | 7.4 |
| Recognition and identity audits | 5.2 | 44 | 0.009 | 0.007 |
| Clone, apply, rebuild and audits | 91 | 190 | 8.3 | 7.7 |

The rebuild writes each commit to the destination store, and its time follows
the machine's load more than the commit's position. Apply still grows a
little, to 0.3 ms per commit at 50,000 records.

The remaining cost is storage work, and it grows linearly. Opening the store
verifies the history once (64 s of user CPU at 50,000 records), recovery
reads it twice more, and replay writes and verifies each commit in the
destination.

The benchmark history holds no corrections and no associations. Once a
history holds a correction revision, every later commit gets the full
recognition audit again, and once it holds an association revision or a
segment re-emission, every later commit gets the full identity audit, so such
a history still replays in time that grows faster than the history. Keeping
the trail across those records is not done yet.
