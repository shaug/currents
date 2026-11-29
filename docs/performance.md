# Startup replay cost

Full startup replay is too slow for a household history, and its cost grows
faster than the history. A synthetic household needed about a minute to
replay 5,000 records, 9 minutes for 20,000 and 39 minutes for 50,000. Fitted
to those runs, a ten-year history of about 200,000 records would take about 9
hours. The decision is to optimize now; see [Decision](#decision).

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
from 5 to 70 during the runs. Wall times for the same store varied up to 2×
between runs, and store open up to 15×. CPU time varied much less, so treat
the wall times as indicative and the growth and the phase shares as the
result.

## Results

| Records | Commits | History | Open | `recover_into` | Peak memory |
| ---: | ---: | --- | ---: | ---: | ---: |
| 5,072 | 859 | 3 months | 2.4–6 s | 64–83 s | 78 MiB |
| 20,033 | 3,360 | 13 months | 12 s | 554 s | 199 MiB |
| 50,038 | 8,382 | 2.8 years | 254 s | 2,324 s | 473 MiB |
| 100,017 | 16,773 | 5.6 years | 188–442 s | not run | 62 MiB (open) |

`recover_into` grew 8.7× from 5,000 to 20,000 records and 4.2× from 20,000 to
50,000, while the history grew 4× and 2.5×. Fitting `a·c + b·c²`, where `c`
is the number of commits, to the 5,000 and 50,000 runs gives `a` = 51 ms and
`b` = 27 µs, which
predicts 477 s at 20,000 (measured 554 s), about 2.3 hours at 100,000 records
and about 9 hours at 200,000. Opening 100,000 records alone used 170–178 s of
user CPU and 370–470 s of system CPU.

Peak memory grows linearly, at about 10 KiB per record, because the domain
projection holds every record. It is not a limit at household scale.

## Where the time goes

Two kinds of work dominate.

**Whole-history passes.** Opening the store reads and verifies the whole
history once. `recover_into` then audits the source prefix, takes its replay
evidence (two passes), streams it for replay, audits the destination (two
passes) and checks the source again (three passes). Each pass costs time in
proportion to the history. At 20,000 records these passes took 524 of 655
seconds in the phase run, and the loop's own read of every commit took 14
seconds. Much of a pass is SQLCipher work: with `cipher_memory_security` on,
every SQLite allocation calls `mlock` and `munlock`. Samples of the running
replay show those two calls as the busiest frames, and system CPU often
exceeds user CPU.

**Per-commit domain work that grows with history.** For each commit, replay
clones the whole projection, and `ReplayEngine::apply` clones the record map
again. `apply` also plans each adoption again with `RecognitionEngine::adopt`
against the prior state. That call revalidates every earlier adoption and
scans every earlier recognition for overlap. The native rebuild clones the
projection once more to check the accounting index before it writes the
commit to the destination. Then `RecognitionEngine::audit` revalidates every
adoption a second time. The table shows milliseconds per commit in the first
and last tenth of each history.

| Phase | 5,000: first | 5,000: last | 20,000: first | 20,000: last |
| --- | ---: | ---: | ---: | ---: |
| Read and verify one commit | 2.1 | 3.3 | 5.1 | 3.4 |
| Clone the projection | 0.02 | 0.7 | 0.15 | 2.7 |
| `ReplayEngine::apply` | 0.07 | 3.9 | 0.6 | 16.2 |
| Native rebuild into the destination | 6.8 | 16.9 | 14.6 | 22.5 |
| `RecognitionEngine::audit` | 0.02 | 2.1 | 0.3 | 9.4 |

Reading a commit stays between 2 and 5 ms wherever it sits in the history.
Clone, apply and the recognition audit cost in proportion to the records
before the commit, so their total grows with the square of the history. That
confirms the review's claim for these phases. The native rebuild also grows,
more slowly. The identity audit stayed under 0.1 ms per commit.

The whole-history passes grow only linearly. At these sizes they still take
most of the time, so the measured total grows by about the 1.6 power of the
history from 5,000 to 50,000 records. The quadratic phases take a larger share
at each size, and at ten years they decide the cost.

Committing new work has the same problem. The benchmark's `generate` step
plans each command against the current projection and then moves the
projection over the new commit, as the service does after its own commits.
That took 22 ms per commit in the first simulated year and 400 ms in the
seventh.

## Decision

Optimize now. The design asks for full verification at startup
([technical design](technical-design.md), section 16), and a full replay
stays under a minute only up to about 5,000 records, three months of this
household. A limit for the current code would have to sit below one year of
history, which already takes about 9 minutes.

The work splits in two:

- Make the per-commit replay checks cost the same at every position, so full
  replay grows linearly. Apply each commit to the projection without cloning
  the whole state, and check each new adoption against an index rather than
  revalidating every earlier one, once rather than twice. The equivalence
  tests that the design requires for incremental checks still apply.
  Currents keeps no support for old formats, so part of the overlap scan can
  go outright: it protects recognitions recorded before adoptions existed.
- Read and verify the source history once per recovery instead of about eight
  times, and audit the destination once.

Snapshots ([CUR-030](https://github.com/shaug/currents/issues/39)) will let
startup after a clean close replay only the commits since the snapshot. That
plan still requires a full replay to restore a backup or upgrade a store, and
a monthly full comparison, so snapshots do not replace this work. Query and per-read cost is
[#281](https://github.com/shaug/currents/issues/281).
