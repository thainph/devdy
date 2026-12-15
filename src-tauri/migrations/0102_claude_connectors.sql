-- claude.ai connectors (Settings -> MCP, "Only use Devdy-managed MCP servers"):
-- which ones a strict Claude run loads, and how far. Metadata only: the login
-- stays with the Claude CLI, Devdy never sees a token.

-- Every connector seen on any Claude account. `access` is the app-wide level;
-- a connector seen for the first time is off.
CREATE TABLE IF NOT EXISTS claude_connectors (
    id         TEXT PRIMARY KEY,               -- mcpsrv_…, the same on every account
    name       TEXT NOT NULL,                  -- without the "claude.ai " prefix
    url        TEXT NOT NULL,
    access     TEXT NOT NULL DEFAULT 'off' CHECK (access IN ('off', 'read', 'full')),
    tools      TEXT NOT NULL DEFAULT '[]',     -- [{ name, read_only, destructive }]
    updated_at TEXT NOT NULL
);

-- Connection state per Claude account. '' = the CLI's own login (no managed
-- account), so account_id can't be a foreign key: see the trigger below.
CREATE TABLE IF NOT EXISTS claude_connector_accounts (
    connector_id TEXT NOT NULL REFERENCES claude_connectors(id) ON DELETE CASCADE,
    account_id   TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'unknown'
                 CHECK (status IN ('connected', 'needs-auth', 'failed', 'unknown')),
    checked_at   TEXT NOT NULL,
    PRIMARY KEY (connector_id, account_id)
);

-- When each account's list was last read.
CREATE TABLE IF NOT EXISTS claude_connector_refreshes (
    account_id   TEXT PRIMARY KEY,
    refreshed_at TEXT NOT NULL
);

-- A project's own level. No row = the app-wide one; 'off' is an override too.
CREATE TABLE IF NOT EXISTS project_claude_connectors (
    project_id   TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    connector_id TEXT NOT NULL REFERENCES claude_connectors(id) ON DELETE CASCADE,
    access       TEXT NOT NULL CHECK (access IN ('off', 'read', 'full')),
    PRIMARY KEY (project_id, connector_id)
);

CREATE TRIGGER IF NOT EXISTS trg_claude_connector_account_deleted
AFTER DELETE ON claude_accounts
BEGIN
    DELETE FROM claude_connector_accounts WHERE account_id = OLD.id;
    DELETE FROM claude_connector_refreshes WHERE account_id = OLD.id;
END;
