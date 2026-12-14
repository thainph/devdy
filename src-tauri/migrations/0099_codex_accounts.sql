-- Multiple Codex (ChatGPT) accounts, isolated by CODEX_HOME.
--
-- Devdy stores only metadata and the per-account home directory. Codex owns the
-- actual credential (`<codex_home>/auth.json`, written by `codex` itself); it is
-- never read, copied, synced or backed up by Devdy. No account = the legacy
-- global `~/.codex` login, exactly as before.
CREATE TABLE IF NOT EXISTS codex_accounts (
    id              TEXT PRIMARY KEY,
    label           TEXT NOT NULL UNIQUE,
    codex_home      TEXT NOT NULL UNIQUE,
    email           TEXT,
    auth_mode       TEXT,
    plan_type       TEXT,
    workspace_name  TEXT,
    status          TEXT NOT NULL DEFAULT 'unknown',
    is_default      INTEGER NOT NULL DEFAULT 0,
    last_checked_at TEXT,
    created_at      TEXT NOT NULL
);

-- Kept for symmetry with Claude (backup / future per-project choice); runs
-- follow the global default and ignore it.
ALTER TABLE projects ADD COLUMN codex_account_id TEXT
    REFERENCES codex_accounts(id) ON DELETE SET NULL;

ALTER TABLE runs ADD COLUMN codex_account_id TEXT
    REFERENCES codex_accounts(id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS idx_projects_codex_account ON projects(codex_account_id);
CREATE INDEX IF NOT EXISTS idx_runs_codex_account ON runs(codex_account_id);

-- Attribute Codex usage ledger rows to the account that produced them (same
-- scheme as `run_usage.claude_account_id`, see 0053): stamped from
-- `runs.codex_account_id` at insert time so the attribution survives the run or
-- the account being deleted. NULL = global ~/.codex or a non-Codex engine.
ALTER TABLE run_usage ADD COLUMN codex_account_id TEXT;

CREATE INDEX IF NOT EXISTS idx_run_usage_codex_account ON run_usage(codex_account_id);

CREATE TRIGGER IF NOT EXISTS trg_run_usage_codex_account
AFTER INSERT ON run_usage
WHEN NEW.engine = 'codex' AND NEW.codex_account_id IS NULL AND NEW.run_id IS NOT NULL
BEGIN
    UPDATE run_usage
       SET codex_account_id = (SELECT r.codex_account_id FROM runs r WHERE r.id = NEW.run_id)
     WHERE id = NEW.id;
END;
