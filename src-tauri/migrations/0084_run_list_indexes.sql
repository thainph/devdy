-- Indexes for the two run lists, so neither scans every run and sorts it.
-- The COALESCE must stay character-for-character the expression the queries
-- order by, or SQLite will not use the index for it.

-- `list_runs` (commands/github.rs): WHERE project_id = ?
-- ORDER BY pinned DESC, <last activity> DESC LIMIT 500.
CREATE INDEX IF NOT EXISTS idx_runs_project_activity
    ON runs(project_id, pinned, COALESCE(last_activity_at, finished_at, started_at, created_at));

-- History (runs/run_history.rs): top-level runs (conductor_run_id IS NULL)
-- ORDER BY <last activity> DESC, id DESC, keyset-paged on the same pair.
CREATE INDEX IF NOT EXISTS idx_runs_conductor_activity
    ON runs(conductor_run_id, COALESCE(last_activity_at, finished_at, started_at, created_at), id);
