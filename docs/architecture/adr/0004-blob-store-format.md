# 0004. Blob store: AES-256-GCM STREAM under a separate key

**Status:** accepted

## Context

Raw messages and attachments can be tens of megabytes. Keeping them in the
database bloats it and makes every page write expensive; keeping them as
plain files would leak them.

## Decision

- Raw messages and attachments are immutable files under
  `<data-dir>/blobs/<shard>/<id>.otb`, encrypted with Tink's AES-GCM-HKDF
  streaming AEAD construction, an instance of STREAM (Hoang, Reyhanitabar,
  Rogaway, Vizár), with primitives from AWS-LC.
- The blob key is a **separate** random 256-bit key, independent of the
  database key. Each blob derives its own AES-256-GCM key with HKDF-SHA-512
  from a fresh 256-bit salt and its blob id, so nonces never repeat under one
  key.
- 64 KiB segments, each authenticated with the header and blob id as
  associated data; the last segment is marked. Truncation, reordering,
  appended bytes, swapping segments or files between blobs, header changes
  and a wrong key are all detected (each tested). Readers return only
  authenticated segments.
- A blob is written to `blobs/tmp/`, fsynced, renamed into place and its
  directory fsynced before its registry row commits, so nothing can reference
  a blob that is not durable. Orphans are swept.

## Consequences

- Memory stays bounded (one segment when reading, a 256 KiB buffer when
  writing), so large attachments stream.
- Each small blob costs two fsyncs (about 8 ms per blob on the measuring Mac);
  raw messages are sealed in batches with the sync batch that references them.
- File names and sizes are visible on disk; contents are not.
- The format is versioned (`"OTBL"`, version 1) and documented in
  `crates/offtray-storage/README.md`.

## Alternatives considered

- **Blobs inside the database** (the earlier prototype used an attached
  SQLCipher database under the same key). Rejected: one key for everything,
  larger database writes.
- **One-shot AES-GCM per file.** Rejected: unbounded memory for large files
  and no streaming reads.
