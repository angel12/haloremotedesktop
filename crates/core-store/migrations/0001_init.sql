CREATE TABLE records (
    id             BLOB PRIMARY KEY,
    rtype          TEXT NOT NULL,
    schema         INTEGER NOT NULL,
    envelope       BLOB NOT NULL,
    deleted        INTEGER NOT NULL DEFAULT 0,
    remote_version TEXT
);
CREATE INDEX records_rtype ON records (rtype);

CREATE TABLE outbox (
    id        BLOB PRIMARY KEY,
    queued_at INTEGER NOT NULL
);

CREATE TABLE quarantine (
    id       BLOB PRIMARY KEY,
    rtype    TEXT NOT NULL,
    envelope BLOB NOT NULL,
    reason   TEXT NOT NULL,
    at       INTEGER NOT NULL
);

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value BLOB NOT NULL
);
