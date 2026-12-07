-- Speed up the PR Inbox latest-run-per-PR lookup (commands/github.rs).
-- The PR Inbox poll queries all review_pr runs joined to repos, ordered by
-- created_at DESC, to find the latest run per (project, repo, PR number).
-- This index covers the WHERE + ORDER BY so each per-PR lookup is a fast
-- index scan rather than a full sequential scan of the runs table.
CREATE INDEX IF NOT EXISTS idx_runs_type_repo_ref
    ON runs (type, repo_id, ref_number, created_at DESC)
    WHERE type = 'review_pr' AND ref_number IS NOT NULL;
