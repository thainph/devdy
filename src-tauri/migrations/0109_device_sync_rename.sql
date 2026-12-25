-- Device sync: the source's row id an item had at the last sync (a rename there is applied as a
-- rename here), and the old key of an item a sync renamed (its undo renames it back).
ALTER TABLE device_sync_base ADD COLUMN source_id TEXT;
ALTER TABLE device_sync_history_items ADD COLUMN renamed_from TEXT;
