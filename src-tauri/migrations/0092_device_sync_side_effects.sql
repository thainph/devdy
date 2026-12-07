-- Device pull sync history: for an item whose change also touches the Keychain or
-- files, the fingerprint of that part before (`side_prev`) and the one the sync
-- is about to write (`side_expected`; NULL: SQLite only). A row left `pending`
-- is recovered only on an exact match: expected → done, previous → dropped,
-- anything else → `needs_attention` (never undone automatically).
ALTER TABLE device_sync_history_items ADD COLUMN side_prev TEXT;
ALTER TABLE device_sync_history_items ADD COLUMN side_expected TEXT;
