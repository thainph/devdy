-- Focus no longer reads a Google Calendar for capacity, calibration is always
-- on, and its AI calls follow the global AI defaults: drop the leftover rows.
DELETE FROM settings
WHERE key IN (
  'focus.calendar_account_id',
  'focus.calendar_ids',
  'focus.calibration_enabled',
  'focus.ai_engine',
  'focus.ai_model'
);
