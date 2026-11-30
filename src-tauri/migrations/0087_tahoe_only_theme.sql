-- Tahoe is the only desktop theme; migrate all saved color_theme values.
UPDATE settings SET value = 'tahoe' WHERE key = 'color_theme';
INSERT OR IGNORE INTO settings (key, value) VALUES ('color_theme', 'tahoe');
