-- Central Cloudflare account management (parallel to azure_accounts). Each
-- account is an ISOLATED wrangler config dir managed by Devdy at
-- `<app_data>/cloudflare-accounts/<id>` (wrangler runs with HOME and
-- XDG_CONFIG_HOME pointed there); the OAuth session (refresh token) lives only
-- in that dir, never in SQLite and never in the user's own wrangler config.
-- SQLite stores only metadata for display, validation cache, and run wiring.
CREATE TABLE IF NOT EXISTS cloudflare_accounts (
    id                TEXT PRIMARY KEY,
    label             TEXT NOT NULL,
    auth_method       TEXT NOT NULL DEFAULT 'oauth' CHECK (auth_method IN ('oauth')),
    cf_account_id     TEXT,           -- Cloudflare account the run targets (CLOUDFLARE_ACCOUNT_ID)
    cf_account_name   TEXT,
    user_email        TEXT,           -- signed-in Cloudflare user (display only)
    scopes            TEXT,           -- JSON array of granted OAuth scopes
    wrangler_version  TEXT,           -- wrangler version the account was last validated with
    tags              TEXT,
    last_validated_at TEXT,
    created_at        TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_cloudflare_accounts_label
    ON cloudflare_accounts (lower(trim(label)));

-- The project's DEFAULT Cloudflare account (NULL = none); always one of the
-- enabled accounts below.
ALTER TABLE projects ADD COLUMN cloudflare_account_id TEXT
    REFERENCES cloudflare_accounts(id) ON DELETE SET NULL;

-- Several Cloudflare accounts per project, toggled on/off like 0072. A run's
-- wrangler calls may use any enabled account; the agent picks one per command
-- (DEVDY_CLOUDFLARE_ACCOUNT).
CREATE TABLE IF NOT EXISTS project_cloudflare_accounts (
    project_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    created_at TEXT NOT NULL,                   -- RFC3339
    PRIMARY KEY (project_id, account_id),
    FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE,
    FOREIGN KEY (account_id) REFERENCES cloudflare_accounts(id) ON DELETE CASCADE
);

-- Existing links become enabled accounts (no-op today; kept for parity with 0072).
INSERT OR IGNORE INTO project_cloudflare_accounts (project_id, account_id, created_at)
    SELECT id, cloudflare_account_id, strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    FROM projects WHERE cloudflare_account_id IS NOT NULL;
