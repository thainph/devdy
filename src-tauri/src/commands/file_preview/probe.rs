use serde::Serialize;
use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

use super::encoding;
use crate::commands::files::preview_allows;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileProbe {
    size: u64,
    mtime_ms: u128,
    sniffed: Option<String>,
    is_text: bool,
    encoding: Option<String>,
    shebang: Option<String>,
}

#[tauri::command]
pub async fn probe_file(project_path: String, file_path: String) -> Result<FileProbe, String> {
    tokio::task::spawn_blocking(move || probe(&project_path, &file_path))
        .await
        .map_err(|e| format!("join error: {e}"))?
}

fn probe(project_path: &str, file_path: &str) -> Result<FileProbe, String> {
    let root = Path::new(project_path)
        .canonicalize()
        .map_err(|e| format!("invalid project path: {e}"))?;
    let requested = Path::new(file_path);
    let path = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        root.join(requested)
    };
    let canonical = path
        .canonicalize()
        .map_err(|_| format!("File not found: {file_path}"))?;
    if !preview_allows(&root, &canonical) {
        return Err("Refusing to read a file outside the project".into());
    }
    let mut file = std::fs::File::open(&canonical).map_err(|e| format!("read {file_path}: {e}"))?;
    let metadata = file
        .metadata()
        .map_err(|e| format!("read {file_path}: {e}"))?;
    if !metadata.is_file() {
        return Err(format!("{file_path} is not a file"));
    }
    let mut sample = Vec::new();
    file.by_ref()
        .take(64 * 1024)
        .read_to_end(&mut sample)
        .map_err(|e| format!("read {file_path}: {e}"))?;
    let is_html = canonical
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    let detected = encoding::detect(&sample, is_html);
    let utf16 =
        detected.encoding == encoding_rs::UTF_16LE || detected.encoding == encoding_rs::UTF_16BE;
    let sniffed = if sample.starts_with(b"SQLite format 3\0") {
        Some("application/vnd.sqlite3".to_string())
    } else {
        infer::get(&sample).map(|kind| kind.mime_type().to_string())
    };
    Ok(FileProbe {
        size: metadata.len(),
        mtime_ms: metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis()),
        sniffed,
        shebang: if sample.starts_with(b"#!") {
            Some(
                String::from_utf8_lossy(sample.split(|b| *b == b'\n').next().unwrap_or_default())
                    .trim_end_matches('\r')
                    .chars()
                    .take(200)
                    .collect(),
            )
        } else {
            None
        },
        is_text: utf16 || !sample.contains(&0),
        encoding: if utf16 || !sample.contains(&0) {
            Some(detected.encoding.name().to_string())
        } else {
            None
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_text_binary_and_sqlite() {
        let dir = std::env::temp_dir().join(format!(
            "devdy-probe-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.to_str().unwrap();
        std::fs::write(dir.join("text"), b"hello").unwrap();
        let text = probe(root, "text").unwrap();
        assert!(text.is_text);
        assert_eq!(text.encoding.as_deref(), Some("UTF-8"));
        std::fs::write(dir.join("db"), b"SQLite format 3\0rest").unwrap();
        let db = probe(root, "db").unwrap();
        assert!(!db.is_text);
        assert_eq!(db.sniffed.as_deref(), Some("application/vnd.sqlite3"));
        std::fs::write(dir.join("utf16"), [0xff, 0xfe, b'a', 0]).unwrap();
        let utf16 = probe(root, "utf16").unwrap();
        assert!(utf16.is_text);
        assert_eq!(utf16.encoding.as_deref(), Some("UTF-16LE"));
        std::fs::write(
            dir.join("utf16-no-bom"),
            encoding::encode("hello world", encoding_rs::UTF_16LE, false).unwrap(),
        )
        .unwrap();
        let utf16 = probe(root, "utf16-no-bom").unwrap();
        assert!(utf16.is_text);
        assert_eq!(utf16.encoding.as_deref(), Some("UTF-16LE"));
        let sjis = encoding::by_label("shift_jis").unwrap();
        std::fs::write(
            dir.join("data.csv"),
            encoding::encode("名前,値\r\n東京,大阪\r\n", sjis, false).unwrap(),
        )
        .unwrap();
        assert_eq!(
            probe(root, "data.csv").unwrap().encoding.as_deref(),
            Some("Shift_JIS")
        );
        std::fs::write(dir.join("script"), format!("#!{}\nbody", "x".repeat(300))).unwrap();
        let shebang = probe(root, "script").unwrap().shebang.unwrap();
        assert_eq!(shebang.chars().count(), 200);
        assert!(shebang.starts_with("#!"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_directories_and_missing_paths() {
        let dir = std::env::temp_dir().join(format!(
            "devdy-probe-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.to_str().unwrap();
        assert!(probe(root, ".").is_err());
        assert!(probe(root, "missing").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
