-- Sessions linked to a PR the user authored ("My PRs").
-- `source`: `created` (the run ran `gh pr create` and got this PR's URL back),
-- `branch` (the run worked in the worktree of the PR's head branch) or
-- `manual` (the user linked it, or "Address feedback" started it).
-- owner / repo are stored lowercased, like the My PRs item key.
CREATE TABLE IF NOT EXISTS run_pr_links (
    run_id TEXT NOT NULL,
    owner TEXT NOT NULL,
    repo TEXT NOT NULL,
    pr_number INTEGER NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('created', 'branch', 'manual')),
    created_at TEXT NOT NULL,                   -- RFC3339
    -- Set when the user unlinked it: kept so the automatic detection
    -- (`created` / `branch`) doesn't link the same session again.
    unlinked_at TEXT,
    PRIMARY KEY (run_id, owner, repo, pr_number),
    FOREIGN KEY (run_id) REFERENCES runs(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_run_pr_links_pr ON run_pr_links(owner, repo, pr_number);
