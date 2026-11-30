-- Only the default, contrast, warmnight and tahoe color themes remain. A saved
-- palette that was removed falls back to the default theme.
UPDATE settings SET value = 'default'
WHERE key = 'color_theme'
  AND value IN ('macos', 'graphite', 'crt', 'midautumn', 'monokai', 'tokyonight', 'nord');
