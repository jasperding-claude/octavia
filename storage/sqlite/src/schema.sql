CREATE TABLE IF NOT EXISTS points (
 -- Permanent point dictionary, one row per observed identity.
 id INTEGER PRIMARY KEY, -- Positive local point number, signed 64-bit.
 point_id TEXT UNIQUE NOT NULL -- Permanent nonempty UTF-8 identifier.
);
CREATE TABLE IF NOT EXISTS events (
 -- Engine audit history, one row per event UUID.
 id TEXT PRIMARY KEY, -- Event identity, UUID text.
 ts INTEGER, -- Occurrence time, signed Unix milliseconds UTC.
 kind INTEGER, -- EventKind code, 1 through 7.
 source TEXT, -- Origin identifier, arbitrary UTF-8.
 severity INTEGER, -- Severity code, 1 (info) through 5 (critical).
 payload TEXT -- Details, any valid JSON value.
);
CREATE INDEX IF NOT EXISTS event_time ON events(ts);
CREATE INDEX IF NOT EXISTS event_kind ON events(kind,ts);
CREATE TABLE IF NOT EXISTS meta (
 -- Database state, one entry per schema or replication key.
 key TEXT PRIMARY KEY, -- State name, schema_version or applied_sequence.
 value TEXT -- Decimal schema version (1) or highest committed unsigned 64-bit sequence.
);
INSERT OR IGNORE INTO meta VALUES('schema_version','1'),('applied_sequence','0');
