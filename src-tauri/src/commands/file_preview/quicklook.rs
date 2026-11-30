//! macOS Quick Look thumbnail fallback.

use serde::Serialize;

#[derive(Serialize)]
pub struct QuicklookPreview {
    kind: &'static str,
    path: String,
}

#[cfg(target_os = "macos")]
mod macos {
    use super::QuicklookPreview;
    use sha2::{Digest, Sha256};
    use std::{
        collections::HashMap,
        fs,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::{Arc, Mutex, OnceLock, Weak},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    const CAP: u64 = 200 * 1024 * 1024;
    const UNSUPPORTED: &str = "Unsupported";

    type KeyLocks = Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>;

    fn key_lock(dir: &Path) -> Arc<Mutex<()>> {
        static LOCKS: OnceLock<KeyLocks> = OnceLock::new();
        let mut locks = LOCKS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(dir).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(dir.to_path_buf(), Arc::downgrade(&lock));
        lock
    }

    fn timeout(timeout_ms: Option<u64>) -> Duration {
        Duration::from_millis(timeout_ms.unwrap_or(15_000).clamp(1_000, 15_000))
    }

    fn cache_root() -> PathBuf {
        std::env::temp_dir().join("devdy-ql")
    }

    fn confined(project: &str, file: &str) -> Result<PathBuf, String> {
        let root = Path::new(project)
            .canonicalize()
            .map_err(|_| UNSUPPORTED.to_string())?;
        let path = root
            .join(file)
            .canonicalize()
            .map_err(|_| UNSUPPORTED.to_string())?;
        if !crate::commands::files::preview_allows(&root, &path) || !path.is_file() {
            return Err(UNSUPPORTED.into());
        }
        Ok(path)
    }

    fn cache_key(path: &Path, modified: SystemTime, size: u64, max_px: u32) -> String {
        use std::os::unix::ffi::OsStrExt;
        let mut hash = Sha256::new();
        hash.update(path.as_os_str().as_bytes());
        let time = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
        hash.update(time.as_secs().to_le_bytes());
        hash.update(time.subsec_nanos().to_le_bytes());
        hash.update(size.to_le_bytes());
        hash.update(max_px.to_le_bytes());
        format!("{:x}", hash.finalize())
    }

    fn result(path: PathBuf) -> QuicklookPreview {
        QuicklookPreview {
            kind: "image",
            path: path.to_string_lossy().into_owned(),
        }
    }

    pub fn preview(
        project: &str,
        file: &str,
        max_px: u32,
        timeout_ms: Option<u64>,
    ) -> Result<QuicklookPreview, String> {
        let path = confined(project, file)?;
        if max_px == 0 || max_px > 8192 {
            return Err(UNSUPPORTED.into());
        }
        let meta = fs::metadata(&path).map_err(|_| UNSUPPORTED.to_string())?;
        let key = cache_key(
            &path,
            meta.modified().map_err(|_| UNSUPPORTED.to_string())?,
            meta.len(),
            max_px,
        );
        let root = cache_root();
        let dir = root.join(key);
        let lock = key_lock(&dir);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let output = dir.join("preview.png");
        if output.is_file() {
            return Ok(result(output));
        }
        if dir.join("unsupported").is_file() {
            return Err(UNSUPPORTED.into());
        }
        fs::create_dir_all(&root).map_err(|_| UNSUPPORTED.to_string())?;
        // Unique staging directories avoid exposing partial files to concurrent callers.
        let staging = root.join(format!(
            ".tmp-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        fs::create_dir(&staging).map_err(|_| UNSUPPORTED.to_string())?;
        let attempt = (|| {
            let mut child = Command::new("/usr/bin/qlmanage")
                .args(["-t", "-s", &max_px.to_string(), "-o"])
                .arg(&staging)
                .arg(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| UNSUPPORTED.to_string())?;
            let start = std::time::Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => break,
                    Ok(Some(_)) | Err(_) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(UNSUPPORTED.into());
                    }
                    Ok(None) if start.elapsed() >= timeout(timeout_ms) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(UNSUPPORTED.into());
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                }
            }
            let generated = staging.join(format!(
                "{}.png",
                path.file_name().ok_or(UNSUPPORTED)?.to_string_lossy()
            ));
            if !generated.is_file() {
                return Err(UNSUPPORTED.into());
            }
            fs::rename(generated, staging.join("preview.png"))
                .map_err(|_| UNSUPPORTED.to_string())?;
            match fs::rename(&staging, &dir) {
                Ok(()) => (),
                Err(_) if output.is_file() => (),
                Err(_) => return Err(UNSUPPORTED.into()),
            }
            Ok(result(output))
        })();
        if attempt.is_err() {
            // Publish a failed result atomically, just like a generated image.
            if fs::write(staging.join("unsupported"), b"Unsupported").is_ok() {
                let _ = fs::rename(&staging, &dir);
            }
        }
        let _ = fs::remove_dir_all(staging);
        attempt
    }

    pub fn open(project: &str, file: &str) -> Result<(), String> {
        let path = confined(project, file)?;
        let mut child = Command::new("/usr/bin/qlmanage")
            .arg("-p")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| UNSUPPORTED.to_string())?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn eviction_order(mut entries: Vec<(PathBuf, SystemTime, u64)>, cap: u64) -> Vec<PathBuf> {
        entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let mut total: u64 = entries.iter().map(|e| e.2).fold(0, u64::saturating_add);
        entries
            .into_iter()
            .filter_map(|(path, _, size)| {
                if total > cap {
                    total = total.saturating_sub(size);
                    Some(path)
                } else {
                    None
                }
            })
            .collect()
    }

    fn dir_size(path: &Path) -> u64 {
        fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                let Ok(meta) = entry.metadata() else {
                    return 0;
                };
                if meta.is_dir() {
                    dir_size(&entry.path())
                } else {
                    meta.len()
                }
            })
            .fold(0, u64::saturating_add)
    }

    pub fn cleanup() {
        let entries = fs::read_dir(cache_root())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let meta = entry.metadata().ok()?;
                if !meta.is_dir() {
                    return None;
                }
                Some((
                    entry.path(),
                    meta.modified().unwrap_or(UNIX_EPOCH),
                    dir_size(&entry.path()),
                ))
            })
            .collect();
        for path in eviction_order(entries, CAP) {
            let _ = fs::remove_dir_all(path);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cache_key_stable_and_sensitive() {
            let p = Path::new("/tmp/a");
            let t = UNIX_EPOCH + Duration::from_secs(42);
            assert_eq!(cache_key(p, t, 3, 100), cache_key(p, t, 3, 100));
            assert_ne!(cache_key(p, t, 3, 100), cache_key(p, t, 3, 101));
            assert_ne!(cache_key(p, t, 3, 100), cache_key(p, t, 4, 100));
            assert_ne!(
                cache_key(p, t, 3, 100),
                cache_key(p, t + Duration::from_nanos(1), 3, 100)
            );
        }

        #[test]
        fn cleanup_oldest_until_under_cap() {
            let e = vec![
                (PathBuf::from("new"), UNIX_EPOCH + Duration::from_secs(2), 5),
                (PathBuf::from("old"), UNIX_EPOCH, 4),
                (
                    PathBuf::from("middle"),
                    UNIX_EPOCH + Duration::from_secs(1),
                    3,
                ),
            ];
            assert_eq!(
                eviction_order(e.clone(), 5),
                vec![PathBuf::from("old"), PathBuf::from("middle")]
            );
            assert!(eviction_order(e, 12).is_empty());
        }

        #[test]
        fn timeout_is_clamped() {
            assert_eq!(timeout(None), Duration::from_secs(15));
            assert_eq!(timeout(Some(0)), Duration::from_secs(1));
            assert_eq!(timeout(Some(4_000)), Duration::from_secs(4));
            assert_eq!(timeout(Some(u64::MAX)), Duration::from_secs(15));
        }

        #[test]
        fn negative_cache_hit() {
            let dir = std::env::temp_dir().join(format!("devdy-ql-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join("sample.unknownextension");
            fs::write(&file, b"sample").unwrap();
            let meta = fs::metadata(&file).unwrap();
            let cached = cache_root().join(cache_key(
                &file.canonicalize().unwrap(),
                meta.modified().unwrap(),
                meta.len(),
                200,
            ));
            fs::create_dir_all(&cached).unwrap();
            fs::write(cached.join("unsupported"), b"Unsupported").unwrap();
            let start = std::time::Instant::now();
            assert!(
                matches!(preview(dir.to_str().unwrap(), file.to_str().unwrap(), 200, None), Err(ref e) if e == UNSUPPORTED)
            );
            assert!(start.elapsed() < Duration::from_secs(1));
            let _ = fs::remove_dir_all(cached);
            let _ = fs::remove_dir_all(dir);
        }

        #[test]
        fn same_key_shares_a_lock() {
            let path = Path::new("test-lock");
            let first = key_lock(path);
            let second = key_lock(path);
            assert!(Arc::ptr_eq(&first, &second));
            assert!(!Arc::ptr_eq(&first, &key_lock(Path::new("other-lock"))));
        }

        #[test]
        fn random_binary_is_unsupported() {
            let dir = std::env::temp_dir().join(format!("devdy-ql-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join("random.unknownextension");
            fs::write(&file, (0..=255).collect::<Vec<u8>>()).unwrap();
            assert!(
                matches!(preview(dir.to_str().unwrap(), file.to_str().unwrap(), 200, Some(1_000)), Err(ref e) if e == UNSUPPORTED)
            );
            let meta = fs::metadata(&file).unwrap();
            let cached = cache_root().join(cache_key(
                &file.canonicalize().unwrap(),
                meta.modified().unwrap(),
                meta.len(),
                200,
            ));
            assert!(cached.join("unsupported").is_file());
            let _ = fs::remove_dir_all(cached);
            let _ = fs::remove_dir_all(dir);
        }

        #[test]
        #[ignore = "requires macOS Quick Look services and a GUI session"]
        fn docx_integration() {
            let dir = std::env::temp_dir().join(format!("devdy-ql-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            let text = dir.join("sample.txt");
            fs::write(&text, "Quick Look test").unwrap();
            assert!(Command::new("/usr/bin/textutil")
                .args(["-convert", "docx"])
                .arg(&text)
                .status()
                .unwrap()
                .success());
            let preview = preview(
                dir.to_str().unwrap(),
                dir.join("sample.docx").to_str().unwrap(),
                800,
                None,
            )
            .unwrap();
            assert!(Path::new(&preview.path).is_file());
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Generate or reuse a Quick Look thumbnail for an allowed file.
#[tauri::command]
pub async fn quicklook_preview(
    project_path: String,
    file_path: String,
    max_px: u32,
    timeout_ms: Option<u64>,
) -> Result<QuicklookPreview, String> {
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(move || {
            macos::preview(&project_path, &file_path, max_px, timeout_ms)
        })
        .await
        .map_err(|_| "Unsupported".to_string())?
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (project_path, file_path, max_px, timeout_ms);
        Err("Unsupported".into())
    }
}

/// Open the allowed file in a full Quick Look window.
#[tauri::command]
pub async fn quicklook_open(project_path: String, file_path: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(move || macos::open(&project_path, &file_path))
            .await
            .map_err(|_| "Unsupported".to_string())?
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (project_path, file_path);
        Err("Unsupported".into())
    }
}

pub fn cleanup_cache() {
    #[cfg(target_os = "macos")]
    macos::cleanup();
}
