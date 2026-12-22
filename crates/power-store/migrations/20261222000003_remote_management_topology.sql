-- Enrollment, remote management, OTA, and topology metadata.

ALTER TABLE nodes ADD COLUMN mac_address TEXT;
ALTER TABLE nodes ADD COLUMN rssi INTEGER;
ALTER TABLE nodes ADD COLUMN ip_source TEXT NOT NULL DEFAULT 'unknown';
ALTER TABLE nodes ADD COLUMN ip_updated_at TEXT;
ALTER TABLE nodes ADD COLUMN ports_json TEXT NOT NULL DEFAULT '[]'
  CHECK (json_valid(ports_json) AND json_type(ports_json) = 'array');

CREATE UNIQUE INDEX idx_nodes_mac_address
  ON nodes(mac_address) WHERE mac_address IS NOT NULL;

CREATE TABLE enrollment_tokens (
    id             TEXT    PRIMARY KEY,
    name           TEXT    NOT NULL,
    secret_id      TEXT    NOT NULL REFERENCES secrets(id) ON DELETE RESTRICT,
    allowed_cidrs  TEXT    NOT NULL DEFAULT '[]'
                           CHECK (json_valid(allowed_cidrs) AND json_type(allowed_cidrs) = 'array'),
    expires_at     TEXT,
    max_uses       INTEGER NOT NULL DEFAULT 100 CHECK (max_uses BETWEEN 1 AND 10000),
    use_count      INTEGER NOT NULL DEFAULT 0 CHECK (use_count >= 0),
    revoked_at     TEXT,
    created_at     TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at     TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_enrollment_tokens_active ON enrollment_tokens(revoked_at, expires_at);

CREATE TABLE firmware_images (
    id         TEXT    PRIMARY KEY,
    version    TEXT    NOT NULL,
    filename   TEXT    NOT NULL,
    path       TEXT    NOT NULL,
    sha256     TEXT    NOT NULL UNIQUE,
    size_bytes INTEGER NOT NULL CHECK (size_bytes BETWEEN 1 AND 1310720),
    notes      TEXT    NOT NULL DEFAULT '',
    created_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE ota_jobs (
    id          TEXT    PRIMARY KEY,
    node_id     TEXT    NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    firmware_id TEXT    NOT NULL REFERENCES firmware_images(id) ON DELETE RESTRICT,
    state       TEXT    NOT NULL DEFAULT 'queued',
    message     TEXT    NOT NULL DEFAULT '',
    created_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_ota_jobs_node ON ota_jobs(node_id, created_at DESC);
