-- Device pull sync history: an item's row is written `pending` (with the full
-- fingerprint of the local copy before the change) and committed BEFORE the
-- item is changed, then set `done` with `after_hash` in the same transaction
-- as the change. A row left `pending` (crash, failed finalisation) is recovered
-- from the current state, so an item is never left un-undoable.
ALTER TABLE device_sync_history_items ADD COLUMN state TEXT NOT NULL DEFAULT 'done';
ALTER TABLE device_sync_history_items ADD COLUMN prev_full TEXT;
