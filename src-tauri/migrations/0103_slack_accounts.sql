-- Slack workspaces whose token Devdy itself uses to read and answer threads
-- (Settings -> Slack). Metadata only: each token lives in the OS Keychain,
-- keyed by `id`, on this machine only.
CREATE TABLE IF NOT EXISTS slack_accounts (
    id         TEXT PRIMARY KEY,
    team_id    TEXT UNIQUE,                    -- NULL = copied from an MCP server, not verified yet
    team_name  TEXT NOT NULL,                  -- the MCP server's name until verified
    host       TEXT NOT NULL DEFAULT '',       -- acme.slack.com; '' until verified
    user_id    TEXT NOT NULL DEFAULT '',
    user_name  TEXT,
    is_bot     INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
