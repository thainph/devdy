-- Device pull sync: a journal per item for undo, like the apply's. NULL: not undone
-- (yet); 'pending': committed before the undo changes anything; 'done': undone (in
-- the same transaction as the change); 'skipped': left alone on purpose (edited
-- since, later sync…); 'needs_attention': an interrupted undo left its Keychain /
-- file part in an unexpected state. A history entry gets `undone_at` only once no
-- item is NULL or pending, so an interrupted undo can be run again to complete it.
ALTER TABLE device_sync_history_items ADD COLUMN undo_state TEXT;
ALTER TABLE device_sync_history_items ADD COLUMN undo_side_prev TEXT;
ALTER TABLE device_sync_history_items ADD COLUMN undo_side_expected TEXT;
