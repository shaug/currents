# Full archive v1

A full archive holds one dataset's whole retained history in one encrypted
file. `ArchiveContainer::write_full` in `crates/currents-storage/src/archive.rs`
writes it, `ArchiveContainer::publish` gives it its final name, and
`ArchiveContainer::open_full` reads it back. C13 in
[the contracts](../planning/contracts.md#c13)
states the interfaces; this page states the file.

The archive is the only export. Currents writes no plaintext copy of the
dataset.

## Cipher and journal

The file is a SQLCipher 4 database under `CipherProfileV1`: 4096-byte pages,
HMAC-SHA512 page authentication, no plaintext header and a raw 256-bit
`RecoveryKey`, never a dataset key. The writer opens it with
`open_archive_pool` in rollback-journal mode (`journal_mode=DELETE`), so a
finished archive is one file with no `-wal`, `-shm` or `-journal` beside it.
Readers open it with `open_archive_pool_read_only`, which adds
`query_only=ON`, `trusted_schema=OFF` and `cell_size_check=ON`.

## Tables

[`schemas/archive/v1/archive.sql`](../../schemas/archive/v1/archive.sql)
defines four STRICT tables and no trigger, view or virtual table:

- `archive_manifest` holds one row, slot 0, with the manifest's canonical JSON.
- `archive_records` holds each commit's canonical JSON (`DomainCommitV1`) by
  sequence number, from 1 through the cutoff with no gap, beside the SHA-256
  of those bytes.
- `archive_blobs` holds each retained evidence object's SHA-256 digest and
  byte count.
- `archive_chunks` holds each object's bytes in chunks numbered from 0. A
  chunk holds 1 to `chunk_bytes` bytes, and every chunk but an object's last
  is full. An empty object has no chunk.

## Manifest

[`schemas/archive/v1/manifest.json`](../../schemas/archive/v1/manifest.json)
is the JSON schema of `ArchiveManifestV1`, generated from its Rust
declaration. The `archive_manifest_schema` test fails when the two differ.
The manifest holds no secret. Its fields:

- `format_version` 1, `kind` `Full`, `cipher` `SqlCipher4` and `profile`
  `CipherProfileV1`.
- `key_id`: the `RecoveryKey` ID, as 32 hex digits.
- `dataset_id`: the ID of the dataset the history declares, if it declares one,
  and `cutoff`: the last commit the archive holds.
- `coverage`: what the archive holds, `Records` and `Evidence`.
- `records` and `blobs`: each a count and a digest. A set digest is the
  SHA-256 of `currents/archive/<set>/v1` and a NUL byte, then each member as an
  8-byte big-endian length and its bytes. A record member is the record's
  SHA-256; a blob member is the object's digest and its 8-byte big-endian byte
  count. Records go in sequence order and blobs in digest order.
- `chunks`, `chunk_bytes` and `evidence_bytes`: the chunk count, the chunk
  size the writer used and the evidence byte total.
- `definitions` (the semantic definitions) and `references` (the reference
  closure): sets over the source's definition and reference index rows, in
  commit order. Each member is the canonical JSON of
  `[seq, [position, kind, id, version]]`. A replay that rebuilds the index can
  compare its own rows against them.
- `journal_hash`: the last commit's digest. `domain_hash`, `posting_hash`,
  `identity_map_hash`, `native_head` and `native_leaf_hash` come from
  `HistoryReader::audit_report` at the cutoff.

## Order and chunking

The writer reads the source through one read transaction, the one
`HistoryReader::stream_prefix` opens at the cutoff. It copies each commit that
stream verifies, in order, then each evidence object a commit through the
cutoff retains, in digest order. It checks every object's bytes against its
digest and byte count as it copies them.

## Limits and size estimate

`ArchiveLimits::default()` allows 64 GiB of encrypted bytes, 10,000,000
records and 1 MiB chunks. A caller may pass larger byte or record limits, and
a `chunk_bytes` from 1 byte to 1 MiB.

Before it creates a file, the writer estimates the archive's size from the
same read transaction. Let `B` be the bytes it will copy, which SQL `length()`
sums over the commits and evidence chunks through the cutoff, and `R` the rows
it will write: one per record and per object, plus at most one chunk per
`chunk_bytes` of evidence and one per object. The estimate is
`B + B/32 + 512·R + 64 KiB`, where `B/32` covers each page's encryption
reserve. The writer refuses an export whose record count passes `records` or
whose estimate passes `encrypted_bytes`, and returns a retryable storage
failure when the estimate passes the destination filesystem's free space. While
it writes, it refuses again once the record count or the file's pages pass
those limits.

## Reader checks

`open_full` refuses an archive that is not exactly this format, before it
returns a `ValidatedArchiveSource`. Every refusal is an `IntegrityFailure`
with next action `Recover`, except a manifest `format_version` other than 1,
which is an unsupported-version refusal. It checks, in order:

1. **Key and profile.** `open_archive_pool_read_only` decrypts the file with
   the given `RecoveryKey` under `CipherProfileV1` only. A wrong key or a file
   written under other cipher settings, such as 1,024-byte pages, fails.
2. **Schema.** Each `sqlite_schema` row's `type`, `name`, `tbl_name` and `sql`
   must equal a statement in `archive.sql`, or one of the two automatic
   indexes SQLite adds for the primary keys of `archive_blobs` and
   `archive_chunks`. Every such row must be present. The check reads the rows
   only, so a trigger, view, virtual table, extra or missing table, index or
   column, or changed column type fails before anything loads or runs it.
3. **Field bounds.** SQL `length()` and `typeof()` measure every TEXT and BLOB
   field before anything reads it:

   | Column | Bound |
   | --- | --- |
   | `archive_manifest.canonical` | a BLOB of at most 65,536 bytes, in slot 0 only |
   | `archive_records.digest`, `archive_blobs.digest`, `archive_chunks.digest` | a BLOB of exactly 32 bytes |
   | `archive_records.canonical` | a BLOB of at most 64 MiB, the bound on one commit |
   | `archive_blobs.byte_count` | an integer from 0 to 100 MiB, the bound on one evidence object |
   | `archive_chunks.bytes` | a BLOB of 1 to the manifest's `chunk_bytes` bytes |

   The manifest's `chunk_bytes` must be from 1 byte to 1 MiB.
4. **Relations.** Records run from sequence 1 through the cutoff with no gap
   or repeat. Each blob's chunks run from position 0 with no gap or repeat,
   every chunk but the last holds exactly `chunk_bytes` bytes, and their sizes
   add up to the blob's byte count. Each chunk belongs to a blob
   in `archive_blobs`. The manifest's
   record, blob and chunk counts and evidence total equal the rows'. Every
   blob a record names is present, every blob present is named, and a named
   byte count equals the stored one.
5. **Digests.** Each record's bytes match its stored SHA-256, each blob's
   chunks hash to its digest, and the record and blob sets match the
   manifest.

Checks that need the domain, such as a reference to a missing policy or
calendar definition, belong to the replay that verifies a full archive.

## Publication

1. `write_full` refuses a destination that already exists, removes a stale
   `<destination>.partial` and its rollback journal, and writes a fresh
   `<destination>.partial` in the destination's directory.
2. It writes the manifest last, closes every connection, checks that no
   `-wal`, `-shm` or `-journal` file remains, flushes the file and reopens it
   with `open_full`, which recomputes every count and digest. It leaves the
   file as `<destination>.partial` and reports its size, record count,
   manifest and SHA-256. A failed export removes the partial file.
3. The caller verifies the partial archive, for example by replaying it.
4. `publish` renames `<destination>.partial` to `destination` on the same
   filesystem without replacing an existing file, then flushes the directory.

A killed export leaves at most an encrypted `<destination>.partial` and, if it
was killed inside a write transaction, that file's rollback journal. The next
export to the same destination removes both.

## Left out

An archive holds no derived projection, replay snapshot, native ledger table,
staging row, credential, capability or key. A replay rebuilds the projections
and the native ledger from the records and evidence.
