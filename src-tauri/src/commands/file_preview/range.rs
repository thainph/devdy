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

/// Cached line indexes for recently accessed files.
#[derive(Default, Clone)]
pub struct LargeFileCache(Arc<Mutex<VecDeque<Index>>>);

/// Metadata returned after indexing a file.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexResult {
    line_count: usize,
    size: u64,
    encoding: &'static str,
}

/// Zero-based line and Unicode character column of a match.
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
fn detect_encoding(sample: &[u8]) -> &'static Encoding {
    super::encoding::detect(sample, false).encoding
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
                && requested.is_none_or(|e| e == i.encoding)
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
                if !pos.is_multiple_of(2) || p + 1 >= n || buf[p + 1] != 0 {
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

/// Longest line `read_lines` returns; longer lines are cut so a 1 GB single-line
/// file cannot be pulled into memory by one page request.
const MAX_LINE_BYTES: u64 = 1024 * 1024;

/// Contiguous span read in one go; larger spans (very long lines) are read line by line.
const MAX_SPAN_BYTES: u64 = 8 * 1024 * 1024;

fn decode_line(i: &Index, bytes: &[u8]) -> String {
    let (s, _) = i.encoding.decode_without_bom_handling(bytes);
    s.strip_suffix("\r\n")
        .or_else(|| s.strip_suffix('\n'))
        .unwrap_or(&s)
        .to_string()
}

fn lines(i: &Index, start: usize, count: usize) -> Result<Vec<String>, String> {
    if start >= i.starts.len() {
        return Ok(vec![]);
    }
    let end = start.saturating_add(count).min(i.starts.len());
    let mut f = File::open(&i.path).map_err(|e| e.to_string())?;
    let from = i.starts[start];
    let to = i.starts.get(end).copied().unwrap_or(i.size);
    let mut out = Vec::with_capacity(end - start);
    if to - from > MAX_SPAN_BYTES {
        for n in start..end {
            let line_from = i.starts[n];
            let line_to = i.starts.get(n + 1).copied().unwrap_or(i.size);
            let mut len = (line_to - line_from).min(MAX_LINE_BYTES);
            if i.encoding == UTF_16LE || i.encoding == UTF_16BE {
                // Keep UTF-16 code units whole when cutting.
                len &= !1;
            }
            f.seek(SeekFrom::Start(line_from))
                .map_err(|e| e.to_string())?;
            let mut b = vec![0; len as usize];
            f.read_exact(&mut b).map_err(|e| e.to_string())?;
            out.push(decode_line(i, &b));
        }
        return Ok(out);
    }
    f.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
    let mut b = vec![0; (to - from) as usize];
    f.read_exact(&mut b).map_err(|e| e.to_string())?;
    for n in start..end {
        let line_start = (i.starts[n] - from) as usize;
        let line_end = (i.starts.get(n + 1).copied().unwrap_or(i.size) - from) as usize;
        out.push(decode_line(i, &b[line_start..line_end]));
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
    const BATCH_BYTES: u64 = 8 * 1024 * 1024;
    let mut start = 0;
    while start < i.starts.len() {
        let max_offset = i.starts[start].saturating_add(BATCH_BYTES);
        let end = i
            .starts
            .partition_point(|&offset| offset <= max_offset)
            .max(start + 1);
        // A single long line may exceed the batch size; it must remain intact for regex matching.
        let end = if i.starts.get(end).copied().unwrap_or(i.size) - i.starts[start] > BATCH_BYTES
            && end > start + 1
        {
            end - 1
        } else {
            end
        };
        for (offset, s) in lines(i, start, end - start)?.into_iter().enumerate() {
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
        start = end;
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

/// Index a file for paged reads.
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

/// Read decoded lines from an indexed file.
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

/// Find matches in a file without transferring its contents.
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

/// Read up to 64 KiB and return the bytes as base64.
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
    #[test]
    fn very_long_line_is_capped() {
        let mut data = vec![b'x'; 9 * 1024 * 1024];
        data.extend(b"\nshort");
        let path = fixture(&data);
        let i = get_index(&LargeFileCache::default(), path.clone(), None, MAX_SIZE).unwrap();
        let out = lines(&i, 0, 2).unwrap();
        assert_eq!(out[0].len(), MAX_LINE_BYTES as usize);
        assert_eq!(out[1], "short");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_lines_bom_and_utf16be() {
        for (data, expected) in [
            (&b""[..], vec![]),
            (&b"\n\nend"[..], vec!["", "", "end"]),
            (&b"\xef\xbb\xbffirst\r\nlast"[..], vec!["first", "last"]),
        ] {
            let path = fixture(data);
            let i = get_index(&LargeFileCache::default(), path.clone(), None, MAX_SIZE).unwrap();
            assert_eq!(lines(&i, 0, 20).unwrap(), expected);
            assert!(lines(&i, 0, 0).unwrap().is_empty());
            std::fs::remove_file(path).unwrap();
        }
        let mut data = vec![0xfe, 0xff];
        for c in "one\r\n\ntwo".encode_utf16() {
            data.extend(c.to_be_bytes());
        }
        let path = fixture(&data);
        let i = get_index(&LargeFileCache::default(), path.clone(), None, MAX_SIZE).unwrap();
        assert_eq!(lines(&i, 0, 10).unwrap(), ["one", "", "two"]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn lru_and_encoding_override() {
        let cache = LargeFileCache::default();
        let paths: Vec<_> = (0..5).map(|_| fixture(b"a\nb")).collect();
        for path in &paths[..4] {
            get_index(&cache, path.clone(), None, MAX_SIZE).unwrap();
        }
        get_index(&cache, paths[0].clone(), None, MAX_SIZE).unwrap();
        get_index(&cache, paths[4].clone(), None, MAX_SIZE).unwrap();
        let c = cache.0.lock().unwrap();
        assert_eq!(c.len(), 4);
        assert!(!c.iter().any(|i| i.path == paths[1]));
        assert!(c.iter().any(|i| i.path == paths[0]));
        drop(c);
        let utf16 = get_index(&cache, paths[0].clone(), Some("utf-16le"), MAX_SIZE).unwrap();
        assert_eq!(utf16.encoding, UTF_16LE);
        assert_eq!(utf16.starts.len(), 1);
        let utf8 = get_index(&cache, paths[0].clone(), Some("utf-8"), MAX_SIZE).unwrap();
        assert_eq!(utf8.starts.len(), 2);
        for path in paths {
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn search_boundaries_and_guards() {
        let path = fixture("é猫Ab ab\nAB".as_bytes());
        let i = get_index(&LargeFileCache::default(), path.clone(), None, MAX_SIZE).unwrap();
        let matches = search(&i, "ab", false, false, 2).unwrap();
        assert_eq!(
            matches.iter().map(|m| (m.line, m.col)).collect::<Vec<_>>(),
            [(0, 2), (0, 5)]
        );
        assert_eq!(search(&i, "a.", true, true, 10).unwrap().len(), 1);
        assert!(search(&i, "[", true, true, 10).is_err());
        assert!(search(&i, "ab", false, false, 0).unwrap().is_empty());
        assert_eq!(bytes(&path, i.size, 10).unwrap(), "");
        assert_eq!(bytes(&path, i.size + 1, 10).unwrap(), "");
        assert!(bytes(&path, 0, 65537).is_err());
        assert!(get_index(&LargeFileCache::default(), path.clone(), None, i.size - 1).is_err());
        assert!(get_index(&LargeFileCache::default(), path.clone(), None, i.size).is_ok());
        assert!(resolve(path.parent().unwrap().to_str().unwrap(), "/etc/hosts").is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore]
    fn perf_index_and_search_200mb() {
        use std::time::Instant;
        let path = fixture(b"");
        let mut file = File::create(&path).unwrap();
        let line = b"2026-11-30 INFO request completed successfully with status 200\n";
        let mut block = Vec::new();
        while block.len() < 1024 * 1024 {
            block.extend_from_slice(line);
        }
        for _ in 0..200 {
            file.write_all(&block).unwrap();
        }
        file.flush().unwrap();
        let size = file.metadata().unwrap().len();
        drop(file);
        let now = Instant::now();
        let i = get_index(&LargeFileCache::default(), path.clone(), None, MAX_SIZE).unwrap();
        let indexing = now.elapsed();
        let now = Instant::now();
        assert!(search(&i, "not-present-anywhere", false, true, 1)
            .unwrap()
            .is_empty());
        let searching = now.elapsed();
        eprintln!(
            "size={size} bytes, lines={}, index={indexing:?}, search={searching:?}",
            i.starts.len()
        );
        std::fs::remove_file(path).unwrap();
    }
}
