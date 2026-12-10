# Encrypted connection initialization

CUR-006 owns the private SQLCipher boundary, not production activation, host
Keychain UI, accounting batch construction or archive/restore semantics.

`DatasetKey::new([u8;32])` accepts a raw host-supplied key without Debug, Clone,
serialization, command-line or environment transport. `CipherProfileV1` has no
mutable settings: SQLCipher 4, 4096-byte pages, HMAC-SHA512, encrypted header,
SQLCipher-managed salt, raw256 key and the target's expected crypto provider.
The runtime requires SQLCipher4.20.0; the fixed source inventory retains
SQLx0.9.1/sys0.37.0 and the reviewed official source adaptation.

`open_pool` is trusted private-library plumbing shared by storage and the
transfer-only library. SQLx options never contain the key; statement and slow
logging are disabled and statement caching is disabled. Each connection turns
SQLCipher's own log off before anything else, so failure detail leaves only as
a `CipherError` and never reaches stderr or the system log. Every initial, lazy or
replacement pool connection verifies the cipher, applies key/profile before its
first schema access, authenticates existing contents, and enforces WAL/FULL,
foreign keys, recursive triggers and memory-only temp storage. Missing cipher,
wrong key, unsupported provider and rejected initialization fail closed. A failed
initial acquisition explicitly awaits pool close. The separately inventoried,
default-off SQLx worker-lifetime adaptation is enabled by this private boundary:
rejected, timed-out and cancelled raw initializers retain native thread ownership
and synchronously join on drop, including replacements and startup cancellation.
Normal close awaits Shutdown before joining. Acquisition timeout is not a strict
wall-clock bound: drop can wait for native work beyond that deadline. Currents
uses finite busy waits and no user callbacks/extensions/shared cache; arbitrary
external callbacks can still prevent shutdown. See `patches/sqlx-sqlite/README.md`. `CipherPool::close(self)`
awaits all connections and clears the callback's retained secret. Callers must
release acquired connections and await close before runtime teardown.

A failed open reports whether anything failed a check. A pool timeout, a
locked file, a full disk or an I/O error is `CipherError::Unavailable`, and
`EncryptedStore::open` reports it as `StorageFailure` with `RetrySameCommand`. Every other failure, including
a wrong key, a corrupt page and a failed schema or history check, is
`CipherError::Rejected` and `IntegrityFailure`. After open, every query,
transaction and native writer transaction sorts its errors the same way. A
pool timeout, `SQLITE_BUSY`, `SQLITE_LOCKED`, `SQLITE_FULL` or `SQLITE_IOERR`
reports `StorageFailure` with `RetrySameCommand` on history reads, command
lookups, staging, appends and replays. An append that fails this way has
definitely rolled back. Inside the writer transaction, a native operation that
doubleentry refuses reports `InvalidReference`. Content that fails verification, such as a changed chunk or a commit
whose digest does not match, stays `IntegrityFailure`. A storage failure while `EncryptedStore::open` is creating a new dataset's schema,
such as a timeout or a full disk, can leave part of it, so it reports `StorageFailure` with `Recover`:
the file must be recreated, and a retry would report the partial schema as
`IntegrityFailure`. SQLx retries a connection that fails its checks
until the 2 s deadline and then reports only the timeout, so the pool records
each rejected connection in its `Rejection`. Once that is set, the store and
its history readers report a timeout as `IntegrityFailure`.

A rejected open does not write to the file. SQLite opens an existing WAL before
it can tell that the key is wrong, and a connection that closes last copies the
WAL's committed frames into the database file, whatever its key. Two rules
keep a rejected open from doing that:

- When a WAL file exists, a writable `open_pool` checks the key on a read-only
  connection first. A read-only connection cannot checkpoint, so a wrong key
  leaves a WAL from a crash untouched.
- `CipherPool::close` on a writable pool runs `wal_checkpoint(TRUNCATE)` before
  it closes the connections. Connections that close at the same moment can
  each miss SQLite's last-close checkpoint. Without this step, the next
  opener, keyed or not, would copy the leftover frames into the database file.

`EncryptedStore::open(path, key, profile)` creates native metadata through the
accounting adapter, the namespaced Currents atomic-record table, then the CUR008
authority migration. That migration also creates `currents_snapshot`, which
holds at most one replay snapshot (C06) as opaque bytes beside its `through`;
a write replaces the row, and storage never decodes it. Existing files must
match the reviewed 163-object schema fingerprint before native open; missing
tables, indexes and triggers are not silently repaired. The attestation includes a length-prefixed hash of ordered
object type/name/table/SQL and a separate migration source hash.
`fixtures/storage/schema-v1.json` records the complete inventory from a freshly
initialized SQLCipher file, including native and authority objects. Its schema
SHA-256 is `6ab9443af66303b560460b0313785c40b9d3b257d9d2cfed71d49d1575629267`.
Changes to either schema require regenerating and reviewing this evidence.

Authority definitions, references and content references have covering indexes
beginning with `(seq, position)`. The audit's metadata count, enumeration and
membership queries that filter on this pair use these indexes rather than
scanning those tables across the full history. The definitions' primary key is
`(id, kind, version)`, so a reference or command effect that names a record by ID
alone is one search of that key. The private query-plan regressions explain the same SQL
constants used by the reader. `cargo xtask qualify generated-drift` executes
these regressions and the inventory comparison, in addition to `duplicate_bytes`.
The inventory assertion compares every object and its recomputed fingerprint with
the checked-in evidence and the runtime attestation, including a full reopen.

To regenerate evidence after an intentional schema change, run this from the
repository root:

```sh
CURRENTS_SCHEMA_INVENTORY_OUTPUT="$PWD/target/currents-schema-v1.json" \
  cargo test --locked -p currents-storage --lib \
  schema::tests::reviewed_inventory_matches_opened_schema -- --exact
```

Review the emitted inventory and fingerprint before replacing the fixture and
expected runtime fingerprint, then rerun without the output variable.
Generation does not suppress drift failures or update the expected fingerprint.
The output file contains schema definitions only, from a synthetic dataset.

The separate `key-init.patch` introduces trusted prepared-pool construction;
`authority.patch` adds the named native-owned authority transaction.
`atomic-write.patch` and original upstream test/source hashes remain preserved.
`patches/doubleentry/verify.py` reverses authority, key-init and atomic-write
patches in that order to verify provenance.

C01 reserves key/profile/sys ownership to cipher, not all SQLx use. The private
storage and accounting adapters import exact workspace SQLx for schema and
pool construction. They cannot import sys directly; domain/service/transfer
remain barred from SQLx, and only accounting calls doubleentry. Cipher still
has no owner/domain/accounting dependencies. No raw native handle or SQL enters
a client-facing API.

Run `cargo test --locked -p currents-storage --test encrypted_files` for four behavioral
assertions. `cargo xtask qualify cipher` additionally verifies source/features,
exact assertion execution, all seven lifecycle regressions plus seven upstream
driver tests, and one SQLite/codec definition in the actual host
test executable and transfer static library. Independently run on macOS arm64
(CommonCrypto) and Linux x86_64 (vendored OpenSSL). Gate reports bind the current
host and exact artifact digests; neither cross compilation nor a report from
another host qualifies the local target. On Mac, set `CURRENTS_NM` to an LLVM nm
compatible with the selected Rust LLVM version (for this host,
`/opt/homebrew/opt/llvm/bin/llvm-nm`); older Apple nm cannot inspect new Rust
bitcode members, and that failure is Blocked, not ignored. Its executed version
is recorded in the report. Production gates remain disabled until
all their separate owning prerequisites pass.

Tests use synthetic keys and payloads only. They cover actual DB, WAL, rollback,
SQLite temp, staging, logs and immediate process-exit artifacts, twelve held and
replaced pool connections, a genuinely slow query, and 1,000 independent
runtime open/write/await-close/teardown cycles. This does not certify privileged
memory/core dumps, swap, physical power-loss durability, iOS, Keychain access or
signed deployment. Secret clearing is best effort and cannot erase caller or
native-library copies retroactively. Synthetic success is not permission to
activate real household data.

## Generation registry

A production dataset's registry lives only under `PrivateRoot`, the owner's
Application Support directory. `PrivateRoot::new` resolves the path it is given
and refuses one that is not a directory or whose last two components are not
`Library` and `Application Support`. Temporary, cloud-synced and build
directories fail that test, and so does a symlink into one.
`registry(dataset)` returns `ROOT/Currents/DATASET_ID`, where `ROOT` is the
private root, and creates `Currents` at 0700 when it is missing. It refuses a
`Currents` or dataset directory that is a symlink or has a group or other
permission bit. Each refusal is `InvalidReference` naming `dir`. Scratch stores
under the system temporary directory are disposable copies under a key nothing
keeps, so this rule does not cover them.

`GenerationRegistry` manages a dataset's registry directory. It holds an empty
`lock` file, a `CURRENT` marker naming the active generation, and
`generations/`, with one directory per generation named by its `GenerationId`.
Each generation directory holds `GENERATION`, a copy of its own marker, and
`dataset.db` with its sidecars. Directories are 0700, and `lock`, `CURRENT`,
each `GENERATION` file and `dataset.db` are 0600. SQLite gives `-wal` and
`-shm` the database file's mode, so they are 0600 too. `open` takes an
exclusive, nonblocking `flock` on `lock` for the life of the handle, so a second
open answers `Locked`.

`create` and `open` refuse a registry directory that is a symlink, belongs to
another user or has a group or other permission bit, and a `lock`, `CURRENT`,
`generations` or `PROTECTION` entry that is a symlink. `open_active` refuses a generation
directory or `dataset.db` that is a symlink or has a group or other permission
bit. Each refusal is `InvalidReference` naming `dir`. The registry checks only
what lies inside its own directory, so a registry under a symlinked ancestor,
such as the macOS temporary directory behind `/var`, still opens.

A marker, `GenerationMarkerV1 { format, dataset_id, generation, key_id,
instance_id }`, is canonical JSON, and `format` is 1. `key_id` is the host's
nonsecret name for the generation's `DatasetKey`; the registry never holds key
bytes. `open` answers `UnsupportedVersion` with `Upgrade` for a marker whose
`format` is not 1, so an older build refuses a newer registry. It answers
`Unauthorized` for a marker of another dataset, and `IntegrityFailure` with
`Recover` for one that does not decode. `open_active` answers
`IntegrityFailure` when the marked generation's `dataset.db` is missing,
because `EncryptedStore::open` would create an empty one. `retained` lists
every generation's marker and whether `CURRENT` names it.

A crash inside `prepare` can leave an orphan: a generation directory whose
`GENERATION` file is missing or empty. `retained` skips orphans, and `orphans`
lists them by ID. A non-empty `GENERATION` file that does not decode still makes
`retained` answer `IntegrityFailure`. `remove_orphan` deletes an orphan's
directory and refuses any other directory with `InvalidReference` naming
`generation`.

`prepare` creates a generation directory, its `GENERATION` file and an empty
0600 `dataset.db`, then opens the store under the given key. After the caller fills and closes the store,
`activate` flushes `dataset.db` and any `-wal` or `-shm` file, then the
generation directory and `generations/`. It then writes `CURRENT.next`, flushes
it, renames it over `CURRENT` and flushes the registry directory. Database
files are never renamed. A crash or an I/O error before the rename leaves the
old generation selected, and one after it leaves the new one; both stay on disk
and open with their own keys. An I/O error answers `StorageFailure`, and the
caller reopens the registry to learn which generation the marker names.

The owner host opens a dataset with `OwnerDataset::open(request, key, host)`.
`request` is `OwnerOpenV1 { application_support, dataset_id, key_id, mode }`; it
holds no key bytes and refuses unknown fields. The call resolves
`application_support` with `PrivateRoot::new` and names the registry with
`registry(dataset_id)`. `Create` calls `create`, then `prepare` with the key,
`key_id` and a new random instance ID, then `activate`; the service runs on the
store `prepare` opened, because the key cannot be copied. `Open` calls `open`
and `open_active`. The service then launches from its snapshot or by full
replay into a store in a new `ScratchDirectory`, which is removed before the
call returns. A failed launch closes the service and returns the launch's
error. `OwnerDataset` holds the registry, and so its lock, until `close`
returns, so a second open of the dataset answers `Locked`. `marker` returns the
active generation's marker, whose instance ID each request context must give.

The registry also holds `PROTECTION`, the dataset's backup record. It is
canonical JSON, `ProtectionRecordV1 { format, dataset_id, destination, backups,
last_failure, last_restore_check, rollback, removed }`, with `format` 1, and it
holds no key bytes and no financial fields. `destination` is the owner's backup
directory. Each entry in `backups` is a verified backup archive,
`BackupRecordV1 { generation, instance_id, cutoff, completed_at, archive,
archive_digest, journal_hash, recovery_key_id }`. `last_failure` holds the time
and error class of the latest failed backup, `last_restore_check` the time and
archive digest of the latest restore check, and `rollback` the instance a
restore made older than a recorded backup. `protection` reads the file, or an
empty record when it is missing, and refuses it as `open` refuses `CURRENT`:
another format answers `UnsupportedVersion`, another dataset `Unauthorized`,
and bytes that do not decode `IntegrityFailure`. `update_protection` applies a
change to the record, writes `PROTECTION.next` at 0600, flushes it, renames it
over `PROTECTION` and flushes the registry directory, so a failure before the
rename leaves the old record. `set_backup_destination` refuses a relative path,
a path ending in `..`, a path that is missing, not a directory or a symlink,
however it is spelled, and a path inside the registry directory, each with
`InvalidReference` naming `destination`. It records the path without a trailing
`/` or `/.`.

`protection_state(head, recovery_key_stored)` adds the active generation and the
destination's state: `Unset`, `Unavailable` when the path is missing or
not a directory, `SameDevice` when it shares the registry directory's device,
or `OtherDevice`. `BackupPolicy::evaluate(state, now)` then judges protection
from that state and the host's wall-clock time. Only backups of the active
instance count, so a restored dataset falls due at once. A backup is due when
the active instance has none, or when its newest backup's cutoff differs from
the head and that backup completed `BACKUP_INTERVAL` (24 hours) or more before
`now`, or after `now`. An unchanged dataset stays protected however old its
backup is. The action is `BackUp` when a backup is due and the destination is
reachable, `AskForRecoveryKey` when the host also stores no recovery key, and
`Wait` otherwise. Protection is degraded by a missing or unavailable
destination, a destination on the registry's device, a due backup, a due backup
with no stored recovery key, and a failure newer than the newest backup.

`BackupCoordinator::back_up` writes each backup to a new file in the
destination, `currents-DATASET_ID-CUTOFF-RANDOM.cur`, where `CUTOFF` is the
basis's commit and `RANDOM` is 16 random hex digits, so each backup keeps its
own file. It exports through `maintain(Export)`, which publishes the file only
after full replay verifies it, and a backup counts only after `Export`
publishes it: the registry records it then, and records a refusal as a failure.
`check_restore` replays a recorded backup with `verify_full` under the recovery
key the owner enters, and records the check when the archive's digest matches
the record. Before `GenerationCoordinator::activate` switches the marker to a
restored generation, it sets `rollback` when a recorded backup's cutoff passes
the restored head, and clears it otherwise.

`remove(generation, now)` takes out a generation the dataset no longer uses.
It refuses, in this order, a generation `retained` does not list, the active
generation and a generation of another instance, each with `InvalidReference`
naming `generation`, then answers `IncompleteBasis` naming `backup` when
`PROTECTION` records no backup taken from the active generation. Only a launched
service writes a backup, so that record shows the active generation reopened
and has a verified backup. A generation of an instance a restore replaced may
hold commits no backup holds, so it stays until whole-dataset deletion. `remove`
adds `RemovedGenerationV1 { generation, key_id, removed_at, key_retired_at }` to
`removed`, deletes the `GENERATION` file, so a crash leaves an orphan, and then
removes the directory. Its `Removal { key_id, retire_key }` sets `retire_key`
only when no retained generation still uses the key. The host retires the key
and calls `record_key_retired(key_id, now)`, which sets `key_retired_at` on each
removal with that key ID.

`deletion_plan` lists what whole-dataset deletion touches: the retained
generations, the orphans, the unretired dataset key IDs, the recovery key IDs
and every recorded archive, with whether its file exists. Its `confirmation` is
the SHA-256 of the rest of the plan. `GenerationCoordinator::delete_dataset`
makes the plan again and answers `StaleBasis` with `RefreshBasis`, changing
nothing, when the confirmation differs. Otherwise it closes the running service,
deletes each reachable archive and removes the registry directory. Its
`DeletionReport` names the archives it deleted, those it could not reach or
remove, and the keys the host should retire. Deletion writes no archive.
Deleting a file unlinks it and cannot erase SSD blocks or copies outside the
recorded backups, and exports written elsewhere are not recorded, so the plan
cannot list them.

`cargo test -p currents-storage --test generation_activation` kills the process
and injects an I/O error at each step. The crash claim stops there: whether the
platform's flushes survive power loss needs its own qualification.
