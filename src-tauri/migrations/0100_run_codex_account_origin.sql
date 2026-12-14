-- The Codex account a run's thread was created under. Unlike
-- runs.codex_account_id (SET NULL when the account is deleted) it is kept, so a
-- resume can tell "legacy ~/.codex" (NULL) from "its account was removed".
-- A thread only resumes under the CODEX_HOME that holds its rollout.
ALTER TABLE runs ADD COLUMN codex_account_origin TEXT;
