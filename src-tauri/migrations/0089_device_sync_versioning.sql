-- Device pull sync: per-item base hashes, undo history (device_sync::plan).

-- Hashes agreed at the end of the last sync from each source device. No content.
-- `hash` is the source's copy; `local_hash` this machine's copy right after
-- that sync (NULL: not here). Secret-bearing items hold an HMAC, never a plain hash.
CREATE TABLE IF NOT EXISTS device_sync_base (
    source_device_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    hash TEXT NOT NULL,
    local_hash TEXT,
    version TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (source_device_id, kind, key)
);

-- One row per applied sync (undo). Pruned to the last 3 days and 5 entries.
CREATE TABLE IF NOT EXISTS device_sync_history (
    id TEXT PRIMARY KEY,
    source_device_id TEXT NOT NULL,
    source_alias TEXT NOT NULL DEFAULT '',
    at TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    summary TEXT NOT NULL DEFAULT '{}',
    undone_at TEXT
);

-- What one sync changed here. `previous` is this machine's copy before the
-- sync as JSON (NULL: the sync created it); its secret part, if any, is kept
-- in the Keychain store under the item id. `after_hash` is the local hash the
-- sync left, so an undo never overwrites a later local edit.
CREATE TABLE IF NOT EXISTS device_sync_history_items (
    id TEXT PRIMARY KEY,
    history_id TEXT NOT NULL REFERENCES device_sync_history(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    label TEXT NOT NULL DEFAULT '',
    action TEXT NOT NULL,
    version TEXT NOT NULL,
    previous TEXT,
    has_secret INTEGER NOT NULL DEFAULT 0,
    after_hash TEXT
);

CREATE INDEX IF NOT EXISTS idx_device_sync_history_items_history ON device_sync_history_items (history_id, seq);
