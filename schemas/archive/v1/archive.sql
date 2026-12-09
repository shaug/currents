-- Archive v1 (docs/formats/archive-v1.md). Plain tables only: a reader
-- refuses any trigger, view or virtual table.
CREATE TABLE archive_manifest (
 slot INTEGER PRIMARY KEY CHECK(slot=0), canonical BLOB NOT NULL CHECK(length(canonical)<=65536)
) STRICT;
CREATE TABLE archive_records (
 seq INTEGER PRIMARY KEY CHECK(seq>0), digest BLOB NOT NULL CHECK(length(digest)=32),
 canonical BLOB NOT NULL CHECK(length(canonical)<=67108864)
) STRICT;
CREATE TABLE archive_blobs (
 digest BLOB PRIMARY KEY CHECK(length(digest)=32), byte_count INTEGER NOT NULL CHECK(byte_count>=0 AND byte_count<=104857600)
) STRICT;
CREATE TABLE archive_chunks (
 digest BLOB NOT NULL REFERENCES archive_blobs(digest), position INTEGER NOT NULL CHECK(position>=0),
 bytes BLOB NOT NULL CHECK(length(bytes) BETWEEN 1 AND 1048576), PRIMARY KEY(digest,position)
) STRICT;
