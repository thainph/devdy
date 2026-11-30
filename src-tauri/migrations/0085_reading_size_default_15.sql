-- The default reading text size went from 14px to 15px. A saved "14" is the
-- old default (written by "Reset appearance"), so move it to the new one. Runs
-- once (sqlx records the version): a 14 chosen after this sticks.
UPDATE settings SET value = '15' WHERE key = 'reading_text_size' AND value = '14';
