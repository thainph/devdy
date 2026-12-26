-- Per-project worktree settings are gone: new worktrees always start from the
-- remote's default branch, and preparing a checkout (installing dependencies…)
-- is left to the session (an AI skill) instead of a stored shell command.
-- Older backups / device sync payloads may still carry these keys; they are
-- ignored on import.
ALTER TABLE projects DROP COLUMN worktree_base_branch;
ALTER TABLE projects DROP COLUMN worktree_setup_cmd;
