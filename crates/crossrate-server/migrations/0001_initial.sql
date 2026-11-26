CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    revoked_at INTEGER,
    settings_rev INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE settings (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE snapshots (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    json TEXT NOT NULL,
    ts INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE alert_states (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    active INTEGER NOT NULL,
    since INTEGER,
    count INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE push_tokens (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    token TEXT NOT NULL,
    platform TEXT NOT NULL,
    apns_environment TEXT,
    updated_at INTEGER NOT NULL,
    invalid INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE push_events (
    id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    observation_ts INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    last_error TEXT
);

CREATE INDEX push_events_pending ON push_events(status, next_attempt_at);
CREATE INDEX push_events_device ON push_events(device_id, status);
