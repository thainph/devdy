-- Device pull sync undo journal: `undo_prev_sql` is the fingerprint of the item's
-- SQLite part before its undo; `undo_side_restored` marks an item whose undo put its
-- Keychain / file part back but whose SQLite part rolled back (crash): the next undo
-- completes the SQLite part only (state 'side_restored', retryable).
ALTER TABLE device_sync_history_items ADD COLUMN undo_prev_sql TEXT;
ALTER TABLE device_sync_history_items ADD COLUMN undo_side_restored INTEGER NOT NULL DEFAULT 0;
