-- Device pull sync history: `prev_sql` is the fingerprint of the SQLite part of the
-- local copy before the change. A pending row whose Keychain / file side effect
-- happened is recovered as undoable only while its SQLite part still is that
-- (the transaction rolled back and nobody edited it since); it is then marked
-- `side_only`: its undo puts back only the secret / files, never SQLite fields.
ALTER TABLE device_sync_history_items ADD COLUMN prev_sql TEXT;
ALTER TABLE device_sync_history_items ADD COLUMN side_only INTEGER NOT NULL DEFAULT 0;
