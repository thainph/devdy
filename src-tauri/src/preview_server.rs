//! Token-scoped localhost server for HTML previews.
use crate::commands::{file_preview::encoding, files::preview_allows};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    response::Response,
    routing::get,
    Router,
};
use rand::RngCore;
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub struct PreviewServer {
    inner: tokio::sync::Mutex<Option<Server>>,
}
struct Server {
    port: u16,
    roots: Roots,
}
type Roots = Arc<Mutex<HashMap<String, PathBuf>>>;

#[tauri::command]
pub async fn preview_url(
    project_path: String,
    file_path: String,
    state: tauri::State<'_, PreviewServer>,
) -> Result<String, String> {
    let project = Path::new(&project_path)
        .canonicalize()
        .map_err(|e| format!("invalid project path: {e}"))?;
    let requested = Path::new(&file_path);
    let file = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        project.join(requested)
    };
    let file = file
        .canonicalize()
        .map_err(|e| format!("invalid file path: {e}"))?;
    if !preview_allows(&project, &file) {
        return Err("Refusing to preview a file outside allowed roots".into());
    }
    if !file.is_file() {
        return Err("Preview path is not a file".into());
    }
    let root = if file.starts_with(&project) {
        project
    } else {
        file.parent()
            .ok_or("Missing parent directory")?
            .to_path_buf()
    };
    let relative = file.strip_prefix(&root).map_err(|e| e.to_string())?;
    let mut guard = state.inner.lock().await;
    if guard.is_none() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let roots = Roots::default();
        let app = router(roots.clone());
        tauri::async_runtime::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        *guard = Some(Server { port, roots });
    }
    let server = guard.as_ref().unwrap();
    let mut roots = server.roots.lock().map_err(|e| e.to_string())?;
    let token = if let Some((token, _)) = roots.iter().find(|(_, r)| **r == root) {
        token.clone()
    } else {
        let mut random = [0u8; 16];
        loop {
            rand::rngs::OsRng.fill_bytes(&mut random);
            let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
            if !roots.contains_key(&token) {
                roots.insert(token.clone(), root.clone());
                break token;
            }
        }
    };
    let path = relative
        .components()
        .map(|c| percent_encode(&c.as_os_str().to_string_lossy()))
        .collect::<Vec<_>>()
        .join("/");
    Ok(format!(
        "http://127.0.0.1:{}/{}/{}",
        server.port, token, path
    ))
}
fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}
fn router(roots: Roots) -> Router {
    Router::new().fallback(get(serve)).with_state(roots)
}
async fn serve(State(roots): State<Roots>, req: Request) -> Response {
    let path = req.uri().path().trim_start_matches('/');
    let (token, raw) = path.split_once('/').unwrap_or((path, ""));
    let root = match roots.lock().unwrap().get(token).cloned() {
        Some(r) => r,
        None => return response(StatusCode::NOT_FOUND),
    };
    let decoded = match percent_decode(raw) {
        Some(p) => p,
        None => return response(StatusCode::BAD_REQUEST),
    };
    let relative = Path::new(&decoded);
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        || decoded.contains('\\')
    {
        return response(StatusCode::FORBIDDEN);
    }
    let mut target = match root.join(relative).canonicalize() {
        Ok(p) => p,
        Err(_) => return response(StatusCode::NOT_FOUND),
    };
    if !target.starts_with(&root) {
        return response(StatusCode::FORBIDDEN);
    }
    if target.is_dir() {
        target = match target.join("index.html").canonicalize() {
            Ok(p) => p,
            Err(_) => return response(StatusCode::NOT_FOUND),
        };
        if !target.starts_with(&root) {
            return response(StatusCode::FORBIDDEN);
        }
    }
    let bytes = match tokio::fs::read(&target).await {
        Ok(b) => b,
        Err(_) => return response(StatusCode::NOT_FOUND),
    };
    let mime = mime(&target);
    let is_html = mime == "text/html";
    let content_type = if (mime.starts_with("text/")
        || matches!(
            mime,
            "application/javascript" | "application/json" | "image/svg+xml"
        ))
        && !(is_html && encoding::html_encoding(&bytes).is_some())
    {
        format!(
            "{mime}; charset={}",
            encoding::detect(&bytes, is_html).encoding.name()
        )
    } else {
        mime.to_string()
    };
    let size = bytes.len();
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|h| h.to_str().ok());
    let (status, start, end) = if let Some(range) = range {
        match parse_range(range, size) {
            Some((a, b)) => (StatusCode::PARTIAL_CONTENT, a, b),
            None => {
                let mut r = response(StatusCode::RANGE_NOT_SATISFIABLE);
                r.headers_mut().insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes */{size}")).unwrap(),
                );
                return r;
            }
        }
    } else {
        (StatusCode::OK, 0, size.saturating_sub(1))
    };
    let body = if size == 0 {
        Vec::new()
    } else {
        bytes[start..=end].to_vec()
    };
    let mut r = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store");
    if status == StatusCode::PARTIAL_CONTENT {
        r = r.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    r.body(Body::from(body)).unwrap()
}
fn response(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::empty())
        .unwrap()
}
fn parse_range(s: &str, size: usize) -> Option<(usize, usize)> {
    if size == 0 {
        return None;
    }
    let (a, b) = s.strip_prefix("bytes=")?.split_once('-')?;
    if a.is_empty() {
        let n: usize = b.parse().ok()?;
        if n == 0 {
            return None;
        }
        return Some((size.saturating_sub(n), size - 1));
    }
    let start: usize = a.parse().ok()?;
    let end = if b.is_empty() {
        size - 1
    } else {
        b.parse::<usize>().ok()?.min(size - 1)
    };
    if start >= size || end < start {
        None
    } else {
        Some((start, end))
    }
}
fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "application/javascript",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn serves_scoped_files_ranges_and_charsets() {
        let dir = std::env::temp_dir().join(format!(
            "devdy-preview-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/index.html"), "hello world").unwrap();
        let sjis = encoding::by_label("shift_jis").unwrap();
        std::fs::write(
            root.join("plain.html"),
            encoding::encode("日本語の文章です。東京と大阪の日本語です。", sjis, false).unwrap(),
        )
        .unwrap();
        std::fs::write(
            root.join("meta.html"),
            encoding::encode("<meta charset=shift_jis>日本語", sjis, false).unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hosts", root.join("escape")).unwrap();
        let roots = Roots::default();
        roots.lock().unwrap().insert("token".into(), root);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let test_roots = roots.clone();
        let task = tokio::spawn(async move { axum::serve(listener, router(roots)).await.unwrap() });
        let client = reqwest::Client::new();
        let base = format!("http://{addr}");
        let get = |path: &str| client.get(format!("{base}{path}"));
        let r = get("/token/sub/").send().await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(r.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("UTF-8"));
        assert_eq!(r.text().await.unwrap(), "hello world");
        assert_eq!(
            get("/bad/sub/").send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        for path in [
            "/token/../etc/hosts",
            "/token/%2e%2e/etc/hosts",
            "/token/%2e%2e%2fetc/hosts",
            "/token/%2fetc/hosts",
            "/token/escape",
        ] {
            let req = Request::builder().uri(path).body(Body::empty()).unwrap();
            assert_eq!(
                serve(State(test_roots.clone()), req).await.status(),
                StatusCode::FORBIDDEN,
                "{path}"
            );
        }
        for (range, expected) in [("bytes=0-4", "hello"), ("bytes=6-", "world")] {
            let r = get("/token/sub/index.html")
                .header(header::RANGE, range)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(r.headers()[header::ACCEPT_RANGES], "bytes");
            assert_eq!(r.text().await.unwrap(), expected);
        }
        assert_eq!(
            get("/token/sub/index.html")
                .header(header::RANGE, "bytes=100-")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::RANGE_NOT_SATISFIABLE
        );
        let r = get("/token/meta.html").send().await.unwrap();
        assert_eq!(r.headers()[header::CONTENT_TYPE], "text/html");
        assert!(!r
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        let r = get("/token/plain.html").send().await.unwrap();
        assert!(r.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("Shift_JIS"));
        task.abort();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
