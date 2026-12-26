//! Per-project AWS sandbox config files.
//!
//! A run child must never see the user's real `~/.aws`. Instead every run points
//! `AWS_CONFIG_FILE` / `AWS_SHARED_CREDENTIALS_FILE` at a tiny sandbox holding
//! only a region (and an empty credentials file); real credentials are injected
//! per-child by the `aws` shim via the broker.
//!
//! These files are deterministic per project (a project is linked to at most one
//! AWS account), so they are written ONCE when the project's AWS account is
//! configured — NOT on every run. Runs only read them. A project with no linked
//! account shares a single static `_empty` sandbox. This keeps the sandbox count
//! at O(projects) instead of O(runs) and removes the concurrent-write race two
//! parallel runs of the same project would otherwise have.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::Row;

use crate::db::Db;

const AWS_PROJECTS_DIR: &str = "aws-projects";
const EMPTY_DIR: &str = "_empty";

/// The per-project sandbox directory: `<app_data>/aws-projects/<project_id>`.
pub fn project_aws_dir(app_data_dir: &Path, project_id: &str) -> PathBuf {
    app_data_dir.join(AWS_PROJECTS_DIR).join(project_id)
}

/// The shared sandbox for projects with no linked AWS account. It only strips
/// the inherited real config; it never carries a region or credentials.
pub fn empty_aws_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(AWS_PROJECTS_DIR).join(EMPTY_DIR)
}

/// Write `contents` to `path` atomically (temp file in the same dir + rename) so
/// a concurrent reader (an `aws`/SDK child) never observes a truncated file.
fn atomic_write(path: &Path, contents: &str) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent")
    })?;
    std::fs::create_dir_all(dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let tmp = dir.join(format!(".{file_name}.tmp.{}.{nanos}", std::process::id()));
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

/// Is `region` shaped like an AWS region (`ap-northeast-1`, `us-gov-west-1`,
/// `cn-north-1`, `il-central-1`, `eusc-de-east-1`)? Whitelist for every value Devdy writes into an
/// AWS INI file: a region carrying a newline could otherwise inject a
/// `credential_process = <cmd>` line. Mirrors `validRegion` in
/// `sidecar-proxy/aws-multi.mjs` (`^[a-z]{2,4}(-[a-z]+)+-\d{1,2}$`).
pub fn valid_aws_region(region: &str) -> bool {
    let parts: Vec<&str> = region.split('-').collect();
    if parts.len() < 3 || region.len() > 32 {
        return false;
    }
    let letters = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase());
    let (first, rest) = (parts[0], &parts[1..]);
    let (last, middle) = rest.split_last().expect("len >= 3");
    (2..=4).contains(&first.len())
        && letters(first)
        && middle.iter().all(|p| letters(p))
        && (1..=2).contains(&last.len())
        && last.bytes().all(|b| b.is_ascii_digit())
}

/// The sandbox `config` contents for a region: `[default]` plus the region when
/// it passes [`valid_aws_region`]; a bad stored value is dropped (never written).
fn sandbox_config(region: &str) -> String {
    if valid_aws_region(region) {
        format!("[default]\nregion = {region}\n")
    } else {
        tracing::warn!(
            event = "aws_sandbox_invalid_region",
            "linked AWS account has an invalid region; sandbox written without one"
        );
        "[default]\n".to_string()
    }
}

/// Ensure the shared `_empty` sandbox exists. Idempotent; call at startup.
pub fn ensure_empty_sandbox(app_data_dir: &Path) {
    let dir = empty_aws_dir(app_data_dir);
    let _ = atomic_write(&dir.join("config"), "[default]\n");
    let _ = atomic_write(&dir.join("credentials"), "");
}

/// Materialize (or refresh) the per-project sandbox from the project's linked
/// AWS account. When the project has no resolvable account the sandbox is
/// removed. Call this from the commands that link/update AWS config — never from
/// a run.
pub async fn write_project_aws_config(db: &Db, app_data_dir: &Path, project_id: &str) {
    let meta = match crate::runs::broker::token::resolve_aws_runtime_metadata(db, project_id).await
    {
        Ok(Some(meta)) => meta,
        _ => {
            remove_project_aws_config(app_data_dir, project_id);
            return;
        }
    };
    let dir = project_aws_dir(app_data_dir, project_id);
    let _ = atomic_write(&dir.join("config"), &sandbox_config(&meta.region));
    let _ = atomic_write(&dir.join("credentials"), "");
}

/// Remove a project's sandbox (on unlink / project deletion).
pub fn remove_project_aws_config(app_data_dir: &Path, project_id: &str) {
    let _ = std::fs::remove_dir_all(project_aws_dir(app_data_dir, project_id));
}

/// Startup reconciliation: ensure the shared sandbox, (re)write the sandbox for
/// every project that already has a linked account (so projects configured
/// before this scheme still work without a run ever writing), and sweep away the
/// legacy per-run `aws-runs` directory from the old implementation.
pub async fn sync_all(db: &Db, app_data_dir: &Path) {
    ensure_empty_sandbox(app_data_dir);

    if let Ok(rows) = sqlx::query("SELECT id FROM projects WHERE aws_account_id IS NOT NULL")
        .fetch_all(db)
        .await
    {
        for row in rows {
            let id: String = row.get("id");
            write_project_aws_config(db, app_data_dir, &id).await;
        }
    }

    // Legacy scheme wrote one dir per run; none of them are referenced anymore.
    let _ = std::fs::remove_dir_all(app_data_dir.join("aws-runs"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_region_whitelist() {
        for ok in [
            "ap-northeast-1",
            "us-gov-west-1",
            "cn-north-1",
            "il-central-1",
            "eu-west-3",
            "ap-southeast-12",
            "eusc-de-east-1",
            "apx-northeast-1",
        ] {
            assert!(valid_aws_region(ok), "{ok}");
        }
        for bad in [
            "",
            "ap-1",
            "x y",
            "AP-NORTHEAST-1",
            "ap-northeast-1\ncredential_process = /bin/sh -c id",
            "ap-northeast-1 ",
            "ap--1",
            "a-northeast-1",
            "apxxx-northeast-1",
            "eusc-1",
            "ap-northeast-123",
            "ap-northeast-",
            "ap-north east-1",
        ] {
            assert!(!valid_aws_region(bad), "{bad:?}");
        }
    }

    #[test]
    fn invalid_region_not_written() {
        assert_eq!(
            sandbox_config("ap-northeast-1"),
            "[default]\nregion = ap-northeast-1\n"
        );
        let bad = sandbox_config("ap-1\ncredential_process = x");
        assert_eq!(bad, "[default]\n");
        assert!(!bad.contains("credential_process"));
    }
}
