-- At most one default Codex account. Concurrent "first account" creates could
-- each mark their row default; keep the oldest and clear the others, then let
-- a partial unique index enforce it from now on.
UPDATE codex_accounts SET is_default = 0
WHERE is_default = 1
  AND id <> (SELECT id FROM codex_accounts WHERE is_default = 1 ORDER BY created_at, id LIMIT 1);

CREATE UNIQUE INDEX IF NOT EXISTS idx_codex_accounts_single_default
    ON codex_accounts(is_default) WHERE is_default = 1;
