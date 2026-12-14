# Native fixtures

The files in `v1/` hold the engine's exact answers to the Mac app's requests
on synthetic datasets. Each file is a JSON array of pairs: a `request` the
app sends and the `response` the engine answered. The Swift tests replay a
file through `FixtureLink`, so they check the app's text against the engine
without opening a dataset.

| File | Journey |
| --- | --- |
| `v1/directory.json` | Two USD accounts, one EUR account, one party and one category, and the first `Directory` request |
| `v1/review-journey.json` | Six legs on checking, one of them flagged: the inbox query through each filter, the positions, the flag of one more leg through the helper and the inbox through each filter after it, and the inbox after a correction changes one amount |
| `v1/history-journey.json` | Legs on checking and savings, one with no posting date, one split between two categories and two with a tag, a November receipt that covers both accounts and none for the expense account, and the register through seven filters |

The Rust test `cur_037_native_fixtures` in
`crates/currents-service/tests/native_journeys.rs` records each journey and
fails when a file differs from the recording by one byte. To regenerate the
files, run the test with `CURRENTS_NATIVE_FIXTURE_OUTPUT` set to a folder,
review the files it writes there, and copy them into `v1/`:

```sh
mkdir -p /tmp/native-fixtures
CURRENTS_NATIVE_FIXTURE_OUTPUT=/tmp/native-fixtures \
  cargo test -p currents-service --test native_journeys
cp /tmp/native-fixtures/*.json fixtures/native/v1/
```

All data in these files is synthetic.
