-- Sync (spec 2026-11-01 §3). `remote_version` (TEXT) is replaced by
-- `version` (BLOB: CloudKit's archived system fields); the old column stays
-- in place, unused.
ALTER TABLE records ADD COLUMN version BLOB;
UPDATE records SET version = CAST(remote_version AS BLOB) WHERE remote_version IS NOT NULL;
ALTER TABLE quarantine ADD COLUMN version BLOB;
UPDATE quarantine SET version = CAST(remote_version AS BLOB) WHERE remote_version IS NOT NULL;

-- Every local edit takes the next generation; a push clears the entry only
-- if the generation it sent is still the current one.
ALTER TABLE outbox ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbox ADD COLUMN conflicts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbox ADD COLUMN flagged INTEGER NOT NULL DEFAULT 0;

-- Remote records waiting for the vault key, still encrypted.
CREATE TABLE inbox (
    id       BLOB PRIMARY KEY,
    rtype    TEXT NOT NULL,
    schema   INTEGER NOT NULL,
    envelope BLOB NOT NULL,
    version  BLOB NOT NULL,
    seq      INTEGER NOT NULL
);
