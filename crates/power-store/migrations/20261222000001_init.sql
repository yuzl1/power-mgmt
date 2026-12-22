-- power-mgmt initial schema (kept in sync with docs/schema.sql)

CREATE TABLE users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT    NOT NULL COLLATE NOCASE UNIQUE,
    password_hash TEXT    NOT NULL,
    role          TEXT    NOT NULL DEFAULT 'admin'
                          CHECK (role IN ('admin', 'operator', 'viewer')),
    disabled      INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
    created_at    TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at    TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    last_login_at TEXT
);

CREATE TABLE refresh_tokens (
    id         TEXT    PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash BLOB    NOT NULL UNIQUE,
    expires_at TEXT    NOT NULL,
    revoked_at TEXT,
    created_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    user_agent TEXT,
    client_ip  TEXT
);
CREATE INDEX idx_refresh_tokens_user ON refresh_tokens(user_id);

CREATE TABLE secrets (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    kind       TEXT NOT NULL
               CHECK (kind IN ('password', 'ssh_private_key', 'token', 'generic')),
    ciphertext BLOB NOT NULL,
    nonce      BLOB NOT NULL,
    hint       TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE nodes (
    id                    TEXT    PRIMARY KEY,
    name                  TEXT    NOT NULL UNIQUE,
    type                  TEXT    NOT NULL DEFAULT 'esp32c3' CHECK (type IN ('esp32c3')),
    base_url              TEXT    NOT NULL,
    token_secret_id       TEXT    NOT NULL REFERENCES secrets(id),
    force_token_secret_id TEXT    REFERENCES secrets(id),
    allow_cidrs           TEXT    NOT NULL DEFAULT '[]'
                                  CHECK (json_valid(allow_cidrs) AND json_type(allow_cidrs) = 'array'),
    online                INTEGER NOT NULL DEFAULT 0 CHECK (online IN (0, 1)),
    last_seen             TEXT,
    firmware_version      TEXT,
    ip_address            TEXT,
    channel_count         INTEGER NOT NULL DEFAULT 1 CHECK (channel_count BETWEEN 1 AND 16),
    max_pulse_ms          INTEGER NOT NULL DEFAULT 1000
                                  CHECK (max_pulse_ms BETWEEN 50 AND 10000),
    heartbeat_interval_ms INTEGER NOT NULL DEFAULT 5000
                                  CHECK (heartbeat_interval_ms BETWEEN 1000 AND 60000),
    tls_verify            INTEGER NOT NULL DEFAULT 1 CHECK (tls_verify IN (0, 1)),
    tls_fingerprint       TEXT,
    enabled               INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at            TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at            TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE node_channels (
    node_id      TEXT    NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    channel      INTEGER NOT NULL CHECK (channel BETWEEN 0 AND 15),
    name         TEXT    NOT NULL DEFAULT '',
    gpio         INTEGER CHECK (gpio IS NULL OR gpio BETWEEN 0 AND 21),
    idle_level   INTEGER NOT NULL DEFAULT 1 CHECK (idle_level IN (0, 1)),
    active_level INTEGER NOT NULL DEFAULT 0 CHECK (active_level IN (0, 1)),
    pulse_ms     INTEGER NOT NULL DEFAULT 150 CHECK (pulse_ms BETWEEN 10 AND 60000),
    max_pulse_ms INTEGER NOT NULL DEFAULT 1000 CHECK (max_pulse_ms BETWEEN 50 AND 60000),
    PRIMARY KEY (node_id, channel),
    CHECK (idle_level <> active_level)
);

CREATE TABLE devices (
    id                      TEXT    PRIMARY KEY,
    name                    TEXT    NOT NULL UNIQUE,
    description             TEXT    NOT NULL DEFAULT '',
    form_factor             TEXT    NOT NULL DEFAULT 'other'
                                    CHECK (form_factor IN ('laptop', 'desktop', 'server', 'other')),
    enabled                 INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    sort_order              INTEGER NOT NULL DEFAULT 0,
    tags                    TEXT    NOT NULL DEFAULT '[]'
                                    CHECK (json_valid(tags) AND json_type(tags) = 'array'),
    power_driver_type       TEXT    NOT NULL DEFAULT 'esp32c3_node'
                                    CHECK (power_driver_type IN (
                                      'local_gpio', 'local_serial_relay', 'local_hid_relay',
                                      'esp32c3_node', 'wol', 'ssh', 'http_webhook', 'mqtt',
                                      'custom_script', 'none')),
    power_node_id           TEXT    REFERENCES nodes(id) ON DELETE RESTRICT,
    power_channel           INTEGER CHECK (power_channel IS NULL OR power_channel BETWEEN 0 AND 15),
    reset_driver_type       TEXT    CHECK (reset_driver_type IS NULL OR reset_driver_type IN (
                                      'local_gpio', 'local_serial_relay', 'local_hid_relay',
                                      'esp32c3_node', 'wol', 'ssh', 'http_webhook', 'mqtt',
                                      'custom_script', 'none')),
    reset_node_id           TEXT    REFERENCES nodes(id) ON DELETE RESTRICT,
    reset_channel           INTEGER CHECK (reset_channel IS NULL OR reset_channel BETWEEN 0 AND 15),
    pulse_ms                INTEGER NOT NULL DEFAULT 150 CHECK (pulse_ms BETWEEN 10 AND 1000),
    active_level            INTEGER NOT NULL DEFAULT 0 CHECK (active_level IN (0, 1)),
    force_off_ms            INTEGER NOT NULL DEFAULT 5000 CHECK (force_off_ms BETWEEN 4000 AND 6000),
    status                  TEXT    NOT NULL DEFAULT 'unknown'
                                    CHECK (status IN ('unknown', 'offline', 'reachable',
                                                      'online', 'sleeping', 'error', 'transitioning')),
    status_aggregation      TEXT    NOT NULL DEFAULT 'any_online'
                                    CHECK (status_aggregation IN ('any_online', 'all_online',
                                                                  'priority', 'weighted')),
    status_aggregation_config TEXT  NOT NULL DEFAULT '{"threshold":0.8}'
                                    CHECK (json_valid(status_aggregation_config)
                                           AND json_type(status_aggregation_config) = 'object'),
    status_detail           TEXT    NOT NULL DEFAULT '{}'
                                    CHECK (json_valid(status_detail) AND json_type(status_detail) = 'object'),
    last_status_at          TEXT,
    last_online_at          TEXT,
    created_at              TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at              TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_devices_sort ON devices(sort_order, name);
CREATE INDEX idx_devices_node ON devices(power_node_id);

CREATE TABLE device_actions (
    id               TEXT    PRIMARY KEY,
    device_id        TEXT    NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    action           TEXT    NOT NULL
                             CHECK (action IN ('power_on', 'power_off', 'restart',
                                               'force_power_off', 'hard_reset')),
    enabled          INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    confirm_required INTEGER NOT NULL DEFAULT 1 CHECK (confirm_required IN (0, 1)),
    timeout_ms       INTEGER NOT NULL DEFAULT 20000 CHECK (timeout_ms BETWEEN 100 AND 120000),
    created_at       TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at       TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (device_id, action)
);

CREATE TABLE action_steps (
    id                TEXT    PRIMARY KEY,
    action_id         TEXT    NOT NULL REFERENCES device_actions(id) ON DELETE CASCADE,
    seq               INTEGER NOT NULL CHECK (seq >= 0),
    driver_type       TEXT    NOT NULL CHECK (driver_type IN (
                                'local_gpio', 'local_serial_relay', 'local_hid_relay',
                                'esp32c3_node', 'wol', 'ssh', 'http_webhook', 'mqtt',
                                'custom_script', 'none')),
    config            TEXT    NOT NULL DEFAULT '{}'
                              CHECK (json_valid(config) AND json_type(config) = 'object'),
    wait_after_ms     INTEGER NOT NULL DEFAULT 0 CHECK (wait_after_ms BETWEEN 0 AND 60000),
    timeout_ms        INTEGER NOT NULL DEFAULT 10000 CHECK (timeout_ms BETWEEN 100 AND 120000),
    continue_on_error INTEGER NOT NULL DEFAULT 0 CHECK (continue_on_error IN (0, 1)),
    UNIQUE (action_id, seq)
);

CREATE TABLE probes (
    id              TEXT    PRIMARY KEY,
    device_id       TEXT    NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    name            TEXT    NOT NULL DEFAULT '',
    kind            TEXT    NOT NULL CHECK (kind IN (
                            'ping', 'tcp', 'ssh', 'http', 'script', 'esp_led', 'gpio_input')),
    enabled         INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    config          TEXT    NOT NULL DEFAULT '{}'
                            CHECK (json_valid(config) AND json_type(config) = 'object'),
    expect          TEXT    NOT NULL DEFAULT '{}'
                            CHECK (json_valid(expect) AND json_type(expect) = 'object'),
    interval_ms     INTEGER NOT NULL DEFAULT 15000 CHECK (interval_ms BETWEEN 1000 AND 3600000),
    timeout_ms      INTEGER NOT NULL DEFAULT 3000  CHECK (timeout_ms BETWEEN 100 AND 60000),
    retry           INTEGER NOT NULL DEFAULT 1     CHECK (retry BETWEEN 0 AND 10),
    priority        INTEGER NOT NULL DEFAULT 100   CHECK (priority BETWEEN 0 AND 1000),
    weight          REAL    NOT NULL DEFAULT 1.0   CHECK (weight > 0),
    last_state      TEXT    NOT NULL DEFAULT 'unknown'
                            CHECK (last_state IN ('unknown', 'offline', 'reachable',
                                                  'online', 'sleeping', 'error')),
    last_checked_at TEXT,
    last_latency_ms INTEGER,
    last_detail     TEXT    NOT NULL DEFAULT '{}'
                            CHECK (json_valid(last_detail) AND json_type(last_detail) = 'object'),
    last_error      TEXT,
    created_at      TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at      TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_probes_device ON probes(device_id, enabled);

CREATE TABLE operation_logs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id       TEXT    REFERENCES devices(id) ON DELETE SET NULL,
    node_id         TEXT    REFERENCES nodes(id)   ON DELETE SET NULL,
    action          TEXT    NOT NULL,
    trigger_source  TEXT    NOT NULL
                            CHECK (trigger_source IN ('web', 'api', 'scheduled', 'system')),
    actor_user_id   INTEGER REFERENCES users(id) ON DELETE SET NULL,
    request_id      TEXT,
    idempotency_key TEXT,
    client_ip       TEXT,
    start_time      TEXT    NOT NULL,
    end_time        TEXT,
    status          TEXT    NOT NULL
                            CHECK (status IN ('running', 'success', 'failed', 'timeout', 'cancelled')),
    output          TEXT    NOT NULL DEFAULT '',
    error           TEXT,
    detail          TEXT    NOT NULL DEFAULT '{}'
                            CHECK (json_valid(detail) AND json_type(detail) = 'object'),
    created_at      TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_logs_device_time ON operation_logs(device_id, start_time DESC);
CREATE INDEX idx_logs_time        ON operation_logs(start_time DESC);
CREATE INDEX idx_logs_status      ON operation_logs(status);
CREATE UNIQUE INDEX ux_logs_idem  ON operation_logs(idempotency_key)
                                  WHERE idempotency_key IS NOT NULL;

CREATE TABLE settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

INSERT INTO settings(key, value) VALUES
    ('server.public_url',                    ''),
    ('security.scripts_enabled',             'false'),
    ('security.require_confirm_force_off',   'true'),
    ('security.force_off_require_reauth',    'false'),
    ('power.max_pulse_ms',                   '1000'),
    ('power.default_pulse_ms',               '150'),
    ('power.force_off_ms',                   '5000'),
    ('probe.default_interval_ms',            '15000'),
    ('probe.transitioning_grace_ms',         '30000'),
    ('node.heartbeat_interval_ms',           '5000'),
    ('node.offline_after_failures',          '3'),
    ('log.retention_days',                   '90'),
    ('ui.title',                             '远程电源管理'),
    ('ui.theme',                             'auto');

CREATE TABLE schedules (
    id          TEXT    PRIMARY KEY,
    device_id   TEXT    NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    action      TEXT    NOT NULL,
    cron        TEXT    NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_run_at TEXT,
    next_run_at TEXT,
    created_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX idx_schedules_next ON schedules(enabled, next_run_at);
