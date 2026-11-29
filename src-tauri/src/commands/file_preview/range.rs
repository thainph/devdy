use base64::{engine::general_purpose::STANDARD, Engine};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use regex::RegexBuilder;
use serde::Serialize;
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};
const MAX_SIZE: u64 = 1024 * 1024 * 1024;
#[derive(Clone)]
struct Index {
    path: PathBuf,
    modified: SystemTime,
    size: u64,
    encoding: &'static Encoding,
    starts: Arc<Vec<u64>>,
}
#[derive(Default, Clone)]
pub struct LargeFileCache(Arc<Mutex<VecDeque<Index>>>);
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexResult {
    line_count: usize,
    size: u64,
    encoding: &'static str,
}
#[derive(Serialize)]
pub struct SearchMatch {
    line: usize,
    col: usize,
}
fn resolve(project: &str, file: &str) -> Result<PathBuf, String> {
    let root = Path::new(project)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let path = root.join(file).canonicalize().map_err(|e| e.to_string())?;
    if !crate::commands::files::preview_allows(&root, &path) {
        return Err("Refusing to read a file outside the project".into());
    }
    if !path.is_file() {
        return Err("Not a file".into());
    }
    Ok(path)
}
// TODO(merge): replace with encoding::detect
fn detect_encoding(sample: &[u8]) -> &'static Encoding {
    if sample.starts_with(&[0xff, 0xfe]) {
        return UTF_16LE;
    }
    if sample.starts_with(&[0xfe, 0xff]) {
        return UTF_16BE;
    }
    if sample.starts_with(&[0xef, 0xbb, 0xbf]) {
        return UTF_8;
    }
    let pairs = sample.len() / 2;
    if pairs >= 2 {
        let even = sample.chunks_exact(2).filter(|p| p[0] == 0).count();
        let odd = sample.chunks_exact(2).filter(|p| p[1] == 0).count();
        if odd * 3 > pairs && even * 10 < pairs {
            return UTF_16LE;
        }
        if even * 3 > pairs && odd * 10 < pairs {
            return UTF_16BE;
        }
    }
    if std::str::from_utf8(sample).is_ok() {
        return UTF_8;
    }
    let mut d = chardetng::EncodingDetector::new();
    d.feed(sample, true);
    d.guess(None, true)
}
fn get_index(
    cache: &LargeFileCache,
    path: PathBuf,
    override_encoding: Option<&str>,
    max: u64,
) -> Result<Index, String> {
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    let size = meta.len();
    if size > max {
        return Err("File exceeds the 1 GB limit".into());
    }
    let modified = meta.modified().map_err(|e| e.to_string())?;
    let requested = override_encoding
        .map(|s| Encoding::for_label(s.as_bytes()).ok_or_else(|| format!("Unknown encoding: {s}")))
        .transpose()?;
    let previous = {
        let mut c = cache.0.lock().map_err(|e| e.to_string())?;
        if let Some(p) = c.iter().position(|i| {
            i.path == path
                && i.size == size
                && i.modified == modified
                && requested.map_or(true, |e| e == i.encoding)
        }) {
            let i = c.remove(p).unwrap();
            c.push_front(i.clone());
            return Ok(i);
        }
        c.iter().find(|i| i.path == path).map(|i| i.encoding)
    };
    let mut f = File::open(&path).map_err(|e| e.to_string())?;
    let mut sample = vec![0; (size as usize).min(65536)];
    f.read_exact(&mut sample).map_err(|e| e.to_string())?;
    let encoding = requested
        .or(previous)
        .unwrap_or_else(|| detect_encoding(&sample));
    let bom = if encoding == UTF_8 && sample.starts_with(&[0xef, 0xbb, 0xbf]) {
        3
    } else if (encoding == UTF_16LE && sample.starts_with(&[0xff, 0xfe]))
        || (encoding == UTF_16BE && sample.starts_with(&[0xfe, 0xff]))
    {
        2
    } else {
        0
    };
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut starts = if size > bom { vec![bom] } else { vec![] };
    let mut buf = vec![0; 65536];
    let mut offset = 0u64;
    loop {
        let n = (size - offset).min(buf.len() as u64) as usize;
        if n == 0 {
            break;
        }
        f.read_exact(&mut buf[..n]).map_err(|e| e.to_string())?;
        for p in memchr::memchr_iter(10, &buf[..n]) {
            let pos = offset + p as u64;
            let end = if encoding == UTF_16LE {
                if pos % 2 != 0 || p + 1 >= n || buf[p + 1] != 0 {
                    continue;
                }
                pos + 2
            } else if encoding == UTF_16BE {
                if pos % 2 != 1 || p == 0 || buf[p - 1] != 0 {
                    continue;
                }
                pos + 1
            } else {
                pos + 1
            };
            if end < size {
                starts.push(end)
            }
        }
        offset += n as u64;
    }
    let after = f.metadata().map_err(|e| e.to_string())?;
    if after.len() != size || after.modified().map_err(|e| e.to_string())? != modified {
        return Err("File changed while indexing; retry".into());
    }
    let i = Index {
        path,
        modified,
        size,
        encoding,
        starts: Arc::new(starts),
    };
    let mut c = cache.0.lock().map_err(|e| e.to_string())?;
    c.retain(|x| x.path != i.path);
    c.push_front(i.clone());
    c.truncate(4);
    Ok(i)
}
fn lines(i: &Index, start: usize, count: usize) -> Result<Vec<String>, String> {
    if start >= i.starts.len() {
        return Ok(vec![]);
    }
    let end = start.saturating_add(count).min(i.starts.len());
    let mut f = File::open(&i.path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for n in start..end {
        let from = i.starts[n];
        let to = i.starts.get(n + 1).copied().unwrap_or(i.size);
        f.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
        let mut b = vec![0; (to - from) as usize];
        f.read_exact(&mut b).map_err(|e| e.to_string())?;
        let (s, _) = i.encoding.decode_without_bom_handling(&b);
        out.push(
            s.strip_suffix("\r\n")
                .or_else(|| s.strip_suffix('\n'))
                .unwrap_or(&s)
                .to_string(),
        );
    }
    Ok(out)
}
fn search(
    i: &Index,
    q: &str,
    regex: bool,
    case_sensitive: bool,
    limit: usize,
) -> Result<Vec<SearchMatch>, String> {
    let pattern = if regex {
        q.to_string()
    } else {
        regex::escape(q)
    };
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    if limit == 0 {
        return Ok(out);
    }
    for start in (0..i.starts.len()).step_by(1024) {
        for (offset, s) in lines(i, start, 1024)?.into_iter().enumerate() {
            for m in re.find_iter(&s) {
                out.push(SearchMatch {
                    line: start + offset,
                    col: s[..m.start()].chars().count(),
                });
                if out.len() >= limit {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}
fn bytes(path: &Path, offset: u64, len: usize) -> Result<String, String> {
    if len > 65536 {
        return Err("Maximum read length is 64 KB".into());
    }
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut b = Vec::with_capacity(len);
    f.take(len as u64)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    Ok(STANDARD.encode(b))
}
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn index_lines(
    project_path: String,
    file_path: String,
    encoding: Option<String>,
    cache: tauri::State<'_, LargeFileCache>,
) -> Result<IndexResult, String> {
    let c = cache.inner().clone();
    blocking(move || {
        let i = get_index(
            &c,
            resolve(&project_path, &file_path)?,
            encoding.as_deref(),
            MAX_SIZE,
        )?;
        Ok(IndexResult {
            line_count: i.starts.len(),
            size: i.size,
            encoding: i.encoding.name(),
        })
    })
    .await
}
#[tauri::command]
pub async fn read_lines(
    project_path: String,
    file_path: String,
    start: usize,
    count: usize,
    cache: tauri::State<'_, LargeFileCache>,
) -> Result<Vec<String>, String> {
    let c = cache.inner().clone();
    blocking(move || {
        let i = get_index(&c, resolve(&project_path, &file_path)?, None, MAX_SIZE)?;
        lines(&i, start, count)
    })
    .await
}
#[tauri::command]
pub async fn search_file(
    project_path: String,
    file_path: String,
    query: String,
    regex: bool,
    case_sensitive: bool,
    limit: usize,
    cache: tauri::State<'_, LargeFileCache>,
) -> Result<Vec<SearchMatch>, String> {
    let c = cache.inner().clone();
    blocking(move || {
        let i = get_index(&c, resolve(&project_path, &file_path)?, None, MAX_SIZE)?;
        search(&i, &query, regex, case_sensitive, limit)
    })
    .await
}
#[tauri::command]
pub async fn read_bytes(
    project_path: String,
    file_path: String,
    offset: u64,
    len: usize,
) -> Result<String, String> {
    blocking(move || bytes(&resolve(&project_path, &file_path)?, offset, len)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn fixture(data: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "devdy-range-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, data).unwrap();
        path
    }
    #[test]
    fn indexing_search_and_staleness() {
        let path = fixture(b"One\r\ntwo\nlast");
        let cache = LargeFileCache::default();
        let i = get_index(&cache, path.clone(), None, MAX_SIZE).unwrap();
        assert_eq!(lines(&i, 0, 10).unwrap(), ["One", "two", "last"]);
        assert_eq!(search(&i, "ONE", false, false, 10).unwrap().len(), 1);
        assert_eq!(search(&i, "ONE", false, true, 10).unwrap().len(), 0);
        assert_eq!(search(&i, "t.o", true, true, 10).unwrap().len(), 1);
        assert_eq!(bytes(&path, 1, 2).unwrap(), "bmU=");
        assert_eq!(bytes(&path, 999, 4).unwrap(), "");
        assert!(bytes(&path, 0, 65537).is_err());
        assert!(get_index(&cache, path.clone(), None, 2).is_err());
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(b"\nextra").unwrap();
        let i = get_index(&cache, path.clone(), None, MAX_SIZE).unwrap();
        assert_eq!(lines(&i, 3, 1).unwrap(), ["extra"]);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn utf16() {
        let mut data = vec![0xff, 0xfe];
        for c in "first\r\nsecond".encode_utf16() {
            data.extend(c.to_le_bytes());
        }
        let path = fixture(&data);
        let i = get_index(&LargeFileCache::default(), path.clone(), None, MAX_SIZE).unwrap();
        assert_eq!(lines(&i, 0, 10).unwrap(), ["first", "second"]);
        std::fs::remove_file(path).unwrap();
    }
}
