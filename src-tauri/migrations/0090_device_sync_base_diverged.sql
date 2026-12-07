-- Device pull sync, second round (device_sync::apply).
-- `diverged`: the last sync kept this machine's copy over the source's (or an
-- undo put it back), so any later change or deletion on the source is asked,
-- never applied on its own.
ALTER TABLE device_sync_base ADD COLUMN diverged INTEGER NOT NULL DEFAULT 0;
-- The local synced-fields hash before the change (an undo checks it was put back
-- exactly) and, for a deletion, the group memberships / project links the delete
-- removed with it (JSON), so an undo restores them.
ALTER TABLE device_sync_history_items ADD COLUMN prev_hash TEXT;
ALTER TABLE device_sync_history_items ADD COLUMN links TEXT;
