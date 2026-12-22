-- Device sync: which local project a source device's project is, remembered once a sync
-- matched it (by repo, by name, or the user's choice) so renames / repo changes on either side
-- don't break the match. `source_project_key` is the source's project id (or `name:<lowercased
-- name>` for an older peer's bare reference). `local_project_id` NULL = the user chose to skip
-- that project; the row goes away with the local project.
CREATE TABLE IF NOT EXISTS device_sync_project_map (
    source_device_id TEXT NOT NULL,
    source_project_key TEXT NOT NULL,
    local_project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
    source_name TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,                   -- RFC3339
    PRIMARY KEY (source_device_id, source_project_key)
);
CREATE INDEX IF NOT EXISTS idx_device_sync_project_map_local ON device_sync_project_map(local_project_id);
