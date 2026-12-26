//! Devdy's own log files: `<app data>/logs/devdy.log.YYYY-MM-DD`, one per day. The appender
//! keeps [`MAX_FILES`] (pruning at each rollover); files from before the cap existed are
//! trimmed by the maintenance pass with [`beyond_cap`].

use std::path::{Path, PathBuf};

/// File name prefix of the daily log (`devdy.log.2026-12-26`).
pub const PREFIX: &str = "devdy.log";
/// How many daily files are kept.
pub const MAX_FILES: usize = 14;

/// The date part of a daily log file name, `None` for anything else.
pub fn date_of(name: &str) -> Option<&str> {
    let date = name.strip_prefix(PREFIX)?.strip_prefix('.')?;
    let b = date.as_bytes();
    let ok = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    ok.then_some(date)
}

/// Names of the daily logs past the newest `keep` (by the date in the name), oldest first.
/// Pure: anything not named like a daily log is never returned.
pub fn beyond_cap(names: &[String], keep: usize) -> Vec<String> {
    let mut dated: Vec<(&str, &String)> = names
        .iter()
        .filter_map(|n| date_of(n).map(|d| (d, n)))
        .collect();
    // ISO dates sort chronologically as strings; newest first.
    dated.sort_by(|a, b| b.0.cmp(a.0));
    let mut out: Vec<String> = dated
        .into_iter()
        .skip(keep)
        .map(|(_, n)| n.clone())
        .collect();
    out.reverse();
    out
}

/// Daily log files (regular files only) in `dir`: (path, size).
pub fn list(dir: &Path) -> Vec<(PathBuf, String, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            date_of(&name)?;
            let meta = std::fs::symlink_metadata(e.path()).ok()?;
            meta.is_file().then(|| (e.path(), name, meta.len()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_daily_log_names_have_a_date() {
        assert_eq!(date_of("devdy.log.2026-12-26"), Some("2026-12-26"));
        assert_eq!(date_of("devdy.log"), None);
        assert_eq!(date_of("devdy.log.2026-12-2x"), None);
        assert_eq!(date_of("devdy.log.2026-12-26.bak"), None);
        assert_eq!(date_of("other.log.2026-12-26"), None);
    }

    #[test]
    fn keeps_the_newest_fourteen_days() {
        let mut names: Vec<String> = (1..=20)
            .map(|d| format!("devdy.log.2026-11-{d:02}"))
            .collect();
        names.push("notes.txt".into());
        names.push("devdy.log".into());
        let gone = beyond_cap(&names, MAX_FILES);
        assert_eq!(gone.len(), 6);
        assert_eq!(gone.first().unwrap(), "devdy.log.2026-11-01");
        assert_eq!(gone.last().unwrap(), "devdy.log.2026-11-06");
        assert!(beyond_cap(&names[..10], MAX_FILES).is_empty());
    }

    #[test]
    fn appender_cap_matches_the_maintenance_cap() {
        // Writes a few days of logs through the real appender config and checks the files it
        // makes are the ones `list` / `beyond_cap` understand.
        let dir = crate::storage_cleanup::test_dir("app-logs");
        std::fs::create_dir_all(&dir).unwrap();
        for d in 1..=16 {
            std::fs::write(dir.join(format!("devdy.log.2026-10-{d:02}")), b"x").unwrap();
        }
        let appender = tracing_appender::rolling::RollingFileAppender::builder()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix(PREFIX)
            .max_log_files(MAX_FILES)
            .build(&dir)
            .unwrap();
        drop(appender);
        // The appender prunes on start too: at most the cap is left, the oldest went first.
        let mut names: Vec<String> = list(&dir).into_iter().map(|(_, n, _)| n).collect();
        names.sort();
        assert!(names.len() <= MAX_FILES, "{names:?}");
        assert!(!names.contains(&"devdy.log.2026-10-01".to_string()));
        assert!(beyond_cap(&names, MAX_FILES).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
