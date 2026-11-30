use super::structured::checked_path;
use flate2::read::GzDecoder;
use serde::Serialize;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

const MAX: u64 = 50 * 1024 * 1024;

/// Metadata for one archive member.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    path: String,
    size: u64,
    compressed_size: Option<u64>,
    mtime: Option<u64>,
    is_dir: bool,
}

enum Kind {
    Zip,
    Tar,
    TarGz,
    Gz,
}

fn kind(path: &Path) -> Result<Kind, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut head = [0; 512];
    let n = f.read(&mut head).map_err(|e| e.to_string())?;
    if n >= 4
        && (&head[..4] == b"PK\x03\x04"
            || &head[..4] == b"PK\x05\x06"
            || &head[..4] == b"PK\x07\x08")
    {
        return Ok(Kind::Zip);
    }
    if n >= 2 && head[..2] == [0x1f, 0x8b] {
        let mut d = GzDecoder::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
        let mut h = [0; 512];
        let n = d.read(&mut h).map_err(|e| e.to_string())?;
        return Ok(
            if n >= 262 && &h[257..262] == b"ustar"
                || path.to_string_lossy().to_lowercase().ends_with(".tar.gz")
                || path.to_string_lossy().to_lowercase().ends_with(".tgz")
            {
                Kind::TarGz
            } else {
                Kind::Gz
            },
        );
    }
    if n >= 262 && &head[257..262] == b"ustar"
        || path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("tar"))
    {
        return Ok(Kind::Tar);
    }
    Err("Unsupported archive format".into())
}

fn safe(entry: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    if entry.contains('\\') || entry.contains(':') {
        return Err("Unsafe archive entry path".into());
    }
    for c in Path::new(entry).components() {
        match c {
            Component::Normal(s) => out.push(s),
            // `tar czf x.tgz .` stores members as `./src/a.js`.
            Component::CurDir => {}
            _ => return Err("Unsafe archive entry path".into()),
        }
    }
    if out.as_os_str().is_empty() {
        return Err("Unsafe archive entry path".into());
    }
    Ok(out)
}

fn cache(path: &Path) -> Result<PathBuf, String> {
    let metadata = path.metadata().map_err(|e| e.to_string())?;
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    metadata.modified().map_err(|e| e.to_string())?.hash(&mut h);
    metadata.len().hash(&mut h);
    Ok(std::env::temp_dir()
        .join("devdy-archive-preview")
        .join(format!("{:016x}", h.finish())))
}

fn save(path: &Path, name: &str, input: impl Read) -> Result<String, String> {
    save_with_limit(path, name, input, MAX)
}

fn save_with_limit(
    path: &Path,
    name: &str,
    mut input: impl Read,
    max: u64,
) -> Result<String, String> {
    let relative = safe(name)?;
    let root = cache(path)?;
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut current = root.clone();
    let parts: Vec<_> = relative.components().collect();
    for part in &parts[..parts.len() - 1] {
        current.push(part.as_os_str());
        std::fs::create_dir_all(&current).map_err(|e| e.to_string())?;
        current = current.canonicalize().map_err(|e| e.to_string())?;
        if !current.starts_with(&root) {
            return Err("Unsafe cache path".into());
        }
    }
    current.push(parts.last().unwrap().as_os_str());
    if current.exists() {
        let resolved = current.canonicalize().map_err(|e| e.to_string())?;
        if !resolved.starts_with(&root) || !resolved.is_file() {
            return Err("Unsafe cache path".into());
        }
        return Ok(resolved.to_string_lossy().into_owned());
    }
    let tmp = current.with_extension(format!("devdy-{}-tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        let n = std::io::copy(&mut input.by_ref().take(max + 1), &mut out)
            .map_err(|e| e.to_string())?;
        if n > max {
            return Err("Archive entry exceeds 50 MB".into());
        }
        out.flush().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &current).map_err(|e| e.to_string())?;
        Ok(current.to_string_lossy().into_owned())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

fn tar_reader(path: &Path, gz: bool) -> Result<Box<dyn Read>, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    Ok(if gz {
        Box::new(GzDecoder::new(f))
    } else {
        Box::new(f)
    })
}

fn list(path: &Path) -> Result<Vec<Entry>, String> {
    let mut result = Vec::new();
    match kind(path)? {
        Kind::Zip => {
            let mut zip =
                zip::ZipArchive::new(std::fs::File::open(path).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            if zip.len() > 100_000 {
                return Err("Archive has too many entries".into());
            }
            for i in 0..zip.len() {
                let e = zip.by_index(i).map_err(|e| e.to_string())?;
                result.push(Entry {
                    path: e.name().into(),
                    size: e.size(),
                    compressed_size: Some(e.compressed_size()),
                    mtime: e.last_modified().and_then(|d| {
                        chrono::NaiveDate::from_ymd_opt(
                            d.year().into(),
                            d.month().into(),
                            d.day().into(),
                        )?
                        .and_hms_opt(d.hour().into(), d.minute().into(), d.second().into())
                        .and_then(|v| u64::try_from(v.and_utc().timestamp()).ok())
                    }),
                    is_dir: e.is_dir(),
                });
            }
        }
        k @ (Kind::Tar | Kind::TarGz) => {
            let mut a = tar::Archive::new(tar_reader(path, matches!(k, Kind::TarGz))?);
            for e in a.entries().map_err(|e| e.to_string())? {
                if result.len() >= 100_000 {
                    return Err("Archive has too many entries".into());
                }
                let e = e.map_err(|e| e.to_string())?;
                result.push(Entry {
                    path: e
                        .path()
                        .map_err(|e| e.to_string())?
                        .to_string_lossy()
                        .into_owned(),
                    size: e.size(),
                    compressed_size: None,
                    mtime: e.header().mtime().ok(),
                    is_dir: e.header().entry_type().is_dir(),
                });
            }
        }
        Kind::Gz => return Err("Single-file gzip is not an archive".into()),
    }
    Ok(result)
}

fn extract(path: &Path, name: &str) -> Result<String, String> {
    safe(name)?;
    match kind(path)? {
        Kind::Zip => {
            let mut z = zip::ZipArchive::new(std::fs::File::open(path).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            let e = z.by_name(name).map_err(|e| e.to_string())?;
            if !e.is_file() || e.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
                return Err("Entry is not a regular file".into());
            }
            save(path, name, e)
        }
        k @ (Kind::Tar | Kind::TarGz) => {
            let mut a = tar::Archive::new(tar_reader(path, matches!(k, Kind::TarGz))?);
            for (i, e) in a.entries().map_err(|e| e.to_string())?.enumerate() {
                if i >= 100_000 {
                    return Err("Archive has too many entries".into());
                }
                let e = e.map_err(|e| e.to_string())?;
                if e.path_bytes().as_ref() == name.as_bytes() {
                    if !e.header().entry_type().is_file() {
                        return Err("Entry is not a regular file".into());
                    }
                    return save(path, name, e);
                }
            }
            Err("Archive entry not found".into())
        }
        Kind::Gz => Err("Single-file gzip is not an archive".into()),
    }
}

/// List the members of a ZIP or TAR archive.
#[tauri::command]
pub async fn list_archive(project_path: String, file_path: String) -> Result<Vec<Entry>, String> {
    tokio::task::spawn_blocking(move || list(&checked_path(&project_path, &file_path)?))
        .await
        .map_err(|e| e.to_string())?
}

/// Extract one regular archive member into the preview cache.
#[tauri::command]
pub async fn extract_archive_entry(
    project_path: String,
    file_path: String,
    entry: String,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || extract(&checked_path(&project_path, &file_path)?, &entry))
        .await
        .map_err(|e| e.to_string())?
}

/// Decompress a single-file gzip into the preview cache.
#[tauri::command]
pub async fn decompress_gz(project_path: String, file_path: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let path = checked_path(&project_path, &file_path)?;
        if !matches!(kind(&path)?, Kind::Gz) {
            return Err("Not a single-file gzip".into());
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("decompressed");
        save(
            &path,
            name,
            GzDecoder::new(std::fs::File::open(&path).map_err(|e| e.to_string())?),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("devdy-archive-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_zip(path: &Path) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in [
            ("nested/file.txt", "content"),
            ("../evil", "evil"),
            ("/etc/x", "evil"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    fn tar_data() -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "a.txt", &b"abc"[..]).unwrap();
        tar.into_inner().unwrap()
    }

    #[test]
    fn list_zip_tar_and_gzip_by_magic() {
        let dir = dir();
        let zip = dir.join("zip.bin");
        make_zip(&zip);
        assert_eq!(list(&zip).unwrap().len(), 3);
        let tar = dir.join("tar.bin");
        std::fs::write(&tar, tar_data()).unwrap();
        assert_eq!(list(&tar).unwrap()[0].path, "a.txt");
        let tgz = dir.join("compressed.bin");
        let mut encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&tgz).unwrap(),
            flate2::Compression::default(),
        );
        encoder.write_all(&tar_data()).unwrap();
        encoder.finish().unwrap();
        assert_eq!(list(&tgz).unwrap()[0].path, "a.txt");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn extract_nested_and_reuse_cache() {
        let dir = dir();
        let zip = dir.join("test.zip");
        make_zip(&zip);
        let first = extract(&zip, "nested/file.txt").unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"content");
        std::fs::write(&first, b"cached").unwrap();
        let second = extract(&zip, "nested/file.txt").unwrap();
        assert_eq!(first, second);
        assert_eq!(std::fs::read(second).unwrap(), b"cached");
        std::fs::remove_dir_all(cache(&zip).unwrap()).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn extract_dot_prefixed_tar_member() {
        let dir = dir();
        let tar = dir.join("dot.tar");
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        header.as_gnu_mut().unwrap().name[..9].copy_from_slice(b"./src/a.c");
        header.set_cksum();
        builder.append(&header, &b"abc"[..]).unwrap();
        std::fs::write(&tar, builder.into_inner().unwrap()).unwrap();
        assert_eq!(list(&tar).unwrap()[0].path, "./src/a.c");
        let out = extract(&tar, "./src/a.c").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"abc");
        assert!(out.ends_with("src/a.c"));
        std::fs::remove_dir_all(cache(&tar).unwrap()).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reject_unsafe_and_oversize_entries() {
        let dir = dir();
        let zip = dir.join("test.zip");
        make_zip(&zip);
        assert!(extract(&zip, "../evil").is_err());
        assert!(extract(&zip, "/etc/x").is_err());
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
        let entry = archive.by_name("nested/file.txt").unwrap();
        assert!(save_with_limit(&zip, "nested/file.txt", entry, 3)
            .unwrap_err()
            .contains("exceeds"));
        assert!(!cache(&zip).unwrap().join("nested/file.txt").exists());
        std::fs::remove_dir_all(cache(&zip).unwrap()).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn decompress_single_gzip() {
        let dir = dir();
        let gz = dir.join("single.gz");
        let mut encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&gz).unwrap(),
            flate2::Compression::default(),
        );
        encoder.write_all(b"hello").unwrap();
        encoder.finish().unwrap();
        let output = decompress_gz(
            dir.to_string_lossy().into_owned(),
            gz.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(output).unwrap(), b"hello");
        std::fs::remove_dir_all(cache(&gz.canonicalize().unwrap()).unwrap()).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
