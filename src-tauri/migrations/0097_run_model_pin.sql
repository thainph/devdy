-- Per-session model pin. NULL = follow the Settings model for the run's engine
-- (claude_model / codex_model); the account and engine always follow Settings.
ALTER TABLE runs ADD COLUMN model_pin TEXT;
