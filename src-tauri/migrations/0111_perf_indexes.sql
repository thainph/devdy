-- Deleting a session drops its Remote Control audit rows by run_id
-- (remote::audit::delete_for_runs); without an index that is a full scan of a
-- table that holds tens of thousands of rows.
CREATE INDEX IF NOT EXISTS idx_remote_audit_run_id ON remote_audit(run_id);

-- runtime_snapshot::today_stats filters finished runs by
-- `finished_at IS NOT NULL AND finished_at >= ?` and lists the latest ones by
-- `ORDER BY finished_at DESC LIMIT 3`. Most runs are finished, but the partial
-- index still skips running/queued rows and serves both the range and the sort.
CREATE INDEX IF NOT EXISTS idx_runs_finished_at ON runs(finished_at)
    WHERE finished_at IS NOT NULL;
