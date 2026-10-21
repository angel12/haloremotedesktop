-- Migrations are frozen once the first TestFlight build ships: never edit a
-- shipped migration; add a new numbered file instead.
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
    qid            INTEGER PRIMARY KEY AUTOINCREMENT,
    id             BLOB NOT NULL,
    rtype          TEXT NOT NULL,
    schema         INTEGER NOT NULL,
    envelope       BLOB NOT NULL,
    deleted        INTEGER NOT NULL,
    remote_version TEXT,
    reason         TEXT NOT NULL,
    at             INTEGER NOT NULL
);
CREATE INDEX quarantine_id ON quarantine (id);

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value BLOB NOT NULL
);
