-- Initial interseed schema (design.md Section 7, ADR-0003..0005).
-- SQLite WAL mode and foreign_keys=ON are enforced at connection open.

CREATE TABLE IF NOT EXISTS profiles (
    id                      TEXT PRIMARY KEY,
    name                    TEXT NOT NULL UNIQUE,
    enabled                 INTEGER NOT NULL DEFAULT 1,
    source_config_json      TEXT NOT NULL,
    transport_config_json   TEXT NOT NULL,
    verifier_config_json    TEXT NOT NULL,
    staging_dir             TEXT NOT NULL,
    destination_dir         TEXT NOT NULL,
    archive_policy          TEXT NOT NULL DEFAULT 'keep_archives',
    auto_extract            INTEGER NOT NULL DEFAULT 1,
    file_excludes_json      TEXT NOT NULL DEFAULT '[]',
    max_streams_per_file    INTEGER,
    chunk_size_bytes        INTEGER,
    min_free_space_bytes    INTEGER NOT NULL DEFAULT 10737418240,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS queue_rules (
    id                      TEXT PRIMARY KEY,
    profile_id              TEXT NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
    position                INTEGER NOT NULL,
    name                    TEXT NOT NULL,
    matchers_json           TEXT NOT NULL,
    action                  TEXT NOT NULL,
    priority                INTEGER NOT NULL DEFAULT 0,
    destination_override    TEXT,
    auto_extract            INTEGER,
    enabled                 INTEGER NOT NULL DEFAULT 1,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_queue_rules_profile_pos
    ON queue_rules (profile_id, position);

CREATE TABLE IF NOT EXISTS items (
    id                      TEXT PRIMARY KEY,
    profile_id              TEXT NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
    external_id             TEXT NOT NULL,
    name                    TEXT NOT NULL,
    remote_root             TEXT NOT NULL,
    state                   TEXT NOT NULL,
    priority                INTEGER NOT NULL DEFAULT 0,
    total_size              INTEGER NOT NULL DEFAULT 0,
    bytes_downloaded        INTEGER NOT NULL DEFAULT 0,
    destination_override    TEXT,
    auto_extract_override   INTEGER,
    error_message           TEXT,
    metadata_json           TEXT NOT NULL DEFAULT '{}',
    discovered_at           TEXT NOT NULL,
    queued_at               TEXT,
    committed_at            TEXT,
    updated_at              TEXT NOT NULL,
    UNIQUE (profile_id, external_id)
);

CREATE INDEX IF NOT EXISTS idx_items_profile_state
    ON items (profile_id, state, priority DESC, discovered_at ASC);

CREATE TABLE IF NOT EXISTS file_tasks (
    id                      TEXT PRIMARY KEY,
    item_id                 TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    relative_path           TEXT NOT NULL,
    remote_path             TEXT NOT NULL,
    size                    INTEGER NOT NULL,
    remote_mtime            TEXT,
    remote_etag             TEXT,
    chunk_size              INTEGER NOT NULL,
    state                   TEXT NOT NULL,
    local_hash              TEXT,
    remote_hash             TEXT,
    hash_algorithm          TEXT,
    verify_attempts         INTEGER NOT NULL DEFAULT 0,
    error_message           TEXT,
    verified_at             TEXT,
    UNIQUE (item_id, relative_path)
);

CREATE INDEX IF NOT EXISTS idx_file_tasks_item
    ON file_tasks (item_id, state);

CREATE TABLE IF NOT EXISTS chunks (
    file_task_id            TEXT NOT NULL REFERENCES file_tasks(id) ON DELETE CASCADE,
    chunk_index             INTEGER NOT NULL,
    offset                  INTEGER NOT NULL,
    length                  INTEGER NOT NULL,
    state                   TEXT NOT NULL,
    attempts                INTEGER NOT NULL DEFAULT 0,
    last_error              TEXT,
    PRIMARY KEY (file_task_id, chunk_index)
);

CREATE INDEX IF NOT EXISTS idx_chunks_file_state
    ON chunks (file_task_id, state);

CREATE TABLE IF NOT EXISTS bandwidth_schedules (
    id                      TEXT PRIMARY KEY,
    name                    TEXT NOT NULL,
    days_of_week_mask       INTEGER NOT NULL,
    start_minute            INTEGER NOT NULL,
    end_minute              INTEGER NOT NULL,
    max_bytes_per_sec       INTEGER NOT NULL,
    enabled                 INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS transfer_events (
    id                      INTEGER PRIMARY KEY AUTOINCREMENT,
    profile_id              TEXT,
    item_id                 TEXT,
    file_task_id            TEXT,
    level                   TEXT NOT NULL,
    event_type              TEXT NOT NULL,
    message                 TEXT NOT NULL,
    details_json            TEXT,
    created_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_transfer_events_created
    ON transfer_events (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_transfer_events_item
    ON transfer_events (item_id, created_at DESC);
