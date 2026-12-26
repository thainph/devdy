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
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// Lazily initialized server and its root-scoped tokens.
/// Prefix read for charset detection.
const SNIFF_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub struct PreviewServer {
    inner: tokio::sync::Mutex<Option<Server>>,
}

struct Server {
    port: u16,
    roots: Roots,
}

type Roots = Arc<Mutex<HashMap<String, PathBuf>>>;

/// Return a scoped localhost URL for an allowed file.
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
    // Hidden paths are never served (see `has_hidden_component`), so a page that
    // itself lives under one (e.g. `.workspace/docs/x.html`) is rooted at its own
    // directory instead of the project.
    let root = if file.starts_with(&project) && !has_hidden_component(&file, &project) {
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
        let app = router(ServerState {
            roots: roots.clone(),
            port,
        });
        tauri::async_runtime::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        *guard = Some(Server { port, roots });
    }
    let server = guard.as_ref().unwrap();
    let token = token_for_root(&server.roots, &root)?;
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

fn token_for_root(roots: &Roots, root: &Path) -> Result<String, String> {
    let mut roots = roots.lock().map_err(|e| e.to_string())?;
    if let Some((token, _)) = roots.iter().find(|(_, r)| *r == root) {
        return Ok(token.clone());
    }
    loop {
        let mut random = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut random);
        let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
        if !roots.contains_key(&token) {
            roots.insert(token.clone(), root.to_path_buf());
            return Ok(token);
        }
    }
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

#[derive(Clone)]
struct ServerState {
    roots: Roots,
    port: u16,
}

fn router(state: ServerState) -> Router {
    Router::new()
        .fallback(get(serve))
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state,
            security_headers,
        ))
}

async fn security_headers(
    State(state): State<ServerState>,
    req: Request,
    next: axum::middleware::Next,
) -> Response {
    let mut response = if valid_host(&state, &req) {
        next.run(req).await
    } else {
        response(StatusCode::FORBIDDEN)
    };
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn valid_host(state: &ServerState, req: &Request) -> bool {
    let expected = format!("127.0.0.1:{}", state.port);
    let localhost = format!("localhost:{}", state.port);
    let mut hosts = req.headers().get_all(header::HOST).iter();
    let host = hosts.next().and_then(|h| h.to_str().ok());
    hosts.next().is_none() && (host == Some(expected.as_str()) || host == Some(localhost.as_str()))
}

async fn serve(State(state): State<ServerState>, req: Request) -> Response {
    if !valid_host(&state, &req) {
        return response(StatusCode::FORBIDDEN);
    }
    let expected_host = format!("127.0.0.1:{}", state.port);
    let path = req.uri().path().trim_start_matches('/');
    let (token, raw) = path.split_once('/').unwrap_or((path, ""));
    let root = state.roots.lock().unwrap().get(token).cloned();
    let root = match root {
        Some(root) => root,
        None => {
            // Pages using Referrer-Policy: no-referrer cannot resolve root-absolute URLs.
            let referer = req
                .headers()
                .get(header::REFERER)
                .and_then(|h| h.to_str().ok())
                .and_then(|s| s.parse::<axum::http::Uri>().ok());
            if let Some(uri) = referer {
                let valid_origin = uri.scheme_str() == Some("http")
                    && uri.authority().map(|a| a.as_str()) == Some(expected_host.as_str());
                let referer_token = uri
                    .path()
                    .strip_prefix('/')
                    .unwrap_or("")
                    .split('/')
                    .next()
                    .unwrap_or("");
                let known = state.roots.lock().unwrap().contains_key(referer_token);
                if valid_origin && known {
                    let original = req
                        .uri()
                        .path_and_query()
                        .map(|p| p.as_str())
                        .unwrap_or("/");
                    let location = format!("/{referer_token}{original}");
                    if let Ok(value) = HeaderValue::from_str(&location) {
                        let mut r = response(StatusCode::TEMPORARY_REDIRECT);
                        r.headers_mut().insert(header::LOCATION, value);
                        return r;
                    }
                }
            }
            return response(StatusCode::NOT_FOUND);
        }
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
    if !target.starts_with(&root) || has_hidden_component(&target, &root) {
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
    let size = match tokio::fs::metadata(&target).await {
        Ok(m) => m.len() as usize,
        Err(_) => return response(StatusCode::NOT_FOUND),
    };
    let mut file = match tokio::fs::File::open(&target).await {
        Ok(f) => f,
        Err(_) => return response(StatusCode::NOT_FOUND),
    };
    let mime = mime(&target);
    let is_html = mime == "text/html";
    let is_text = mime.starts_with("text/")
        || matches!(
            mime,
            "application/javascript" | "application/json" | "image/svg+xml"
        );
    let content_type = if is_text {
        // Charset detection only needs a prefix; never buffer the whole file.
        let mut sample = Vec::with_capacity(SNIFF_BYTES.min(size));
        if (&mut file)
            .take(SNIFF_BYTES as u64)
            .read_to_end(&mut sample)
            .await
            .is_err()
        {
            return response(StatusCode::NOT_FOUND);
        }
        if is_html && encoding::html_encoding(&sample).is_some() {
            mime.to_string()
        } else {
            format!(
                "{mime}; charset={}",
                encoding::detect(&sample, is_html).encoding.name()
            )
        }
    } else {
        mime.to_string()
    };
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
    let len = if size == 0 { 0 } else { end - start + 1 };
    if file
        .seek(std::io::SeekFrom::Start(start as u64))
        .await
        .is_err()
    {
        return response(StatusCode::NOT_FOUND);
    }
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(file.take(len as u64)));
    let mut r = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store");
    if status == StatusCode::PARTIAL_CONTENT {
        r = r.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    r.body(body).unwrap()
}

/// The served root is usually the whole project, and the previewed page runs
/// scripts, so hidden entries (`.env`, `.git/`, `.ssh/`, `.npmrc`…) are never
/// served: a malicious HTML file in a cloned repo must not read them back.
/// Checked on the resolved path, so a symlink to a dotfile is refused too.
fn has_hidden_component(target: &Path, root: &Path) -> bool {
    target
        .strip_prefix(root)
        .map(|rel| {
            rel.components().any(|c| match c {
                Component::Normal(name) => {
                    let name = name.to_string_lossy();
                    name.starts_with('.') && name != ".well-known"
                }
                _ => false,
            })
        })
        .unwrap_or(true)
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

    struct Fixture {
        dir: PathBuf,
        state: ServerState,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "devdy-preview-test-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir(&dir).unwrap();
            let root = dir.canonicalize().unwrap();
            std::fs::create_dir(root.join("sub")).unwrap();
            std::fs::write(root.join("sub/index.html"), "hello world").unwrap();
            std::fs::write(root.join("range.txt"), vec![b'x'; 200]).unwrap();
            std::fs::write(root.join(".env"), "SECRET=1").unwrap();
            std::fs::create_dir(root.join(".git")).unwrap();
            std::fs::write(root.join(".git/config"), "[core]").unwrap();
            std::fs::create_dir(root.join(".well-known")).unwrap();
            std::fs::write(root.join(".well-known/a.txt"), "ok").unwrap();
            let sjis = encoding::by_label("shift_jis").unwrap();
            std::fs::write(
                root.join("plain.html"),
                encoding::encode("日本語の文章です。東京と大阪の日本語です。", sjis, false)
                    .unwrap(),
            )
            .unwrap();
            std::fs::write(
                root.join("meta.html"),
                encoding::encode("<meta charset=shift_jis>日本語", sjis, false).unwrap(),
            )
            .unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink("/etc/hosts", root.join("escape")).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(root.join(".env"), root.join("env-link")).unwrap();
            let roots = Roots::default();
            roots.lock().unwrap().insert("token".into(), root);
            Self {
                dir,
                state: ServerState { roots, port: 12345 },
            }
        }

        async fn request(&self, path: &str, headers: &[(&str, &str)]) -> Response {
            let mut builder = Request::builder()
                .uri(path)
                .header(header::HOST, "127.0.0.1:12345");
            for (name, value) in headers {
                builder = builder.header(*name, *value);
            }
            serve(
                State(self.state.clone()),
                builder.body(Body::empty()).unwrap(),
            )
            .await
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    macro_rules! forbidden_path {
        ($name:ident, $path:expr) => {
            #[tokio::test]
            async fn $name() {
                let fixture = Fixture::new();
                assert_eq!(
                    fixture.request($path, &[]).await.status(),
                    StatusCode::FORBIDDEN
                );
            }
        };
    }

    forbidden_path!(blocks_dot_dot, "/token/../etc/hosts");
    forbidden_path!(blocks_encoded_dot_dot, "/token/%2e%2e/etc/hosts");
    forbidden_path!(blocks_encoded_slash, "/token/%2fetc/hosts");
    #[cfg(unix)]
    forbidden_path!(blocks_symlink_out, "/token/escape");

    #[tokio::test]
    async fn bad_token_is_404() {
        assert_eq!(
            Fixture::new().request("/bad/file", &[]).await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn range_first_100_bytes() {
        let r = Fixture::new()
            .request("/token/range.txt", &[("range", "bytes=0-99")])
            .await;
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 0-99/200");
        assert_eq!(r.headers()[header::CONTENT_LENGTH], "100");
        assert_eq!(r.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 1000)
                .await
                .unwrap()
                .len(),
            100
        );
    }

    #[tokio::test]
    async fn range_from_offset() {
        let r = Fixture::new()
            .request("/token/range.txt", &[("range", "bytes=100-")])
            .await;
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 100-199/200");
    }

    #[tokio::test]
    async fn range_past_end() {
        let r = Fixture::new()
            .request("/token/range.txt", &[("range", "bytes=200-")])
            .await;
        assert_eq!(r.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes */200");
    }

    #[tokio::test]
    async fn charset_utf8() {
        let r = Fixture::new().request("/token/sub/index.html", &[]).await;
        assert_eq!(
            r.headers()[header::CONTENT_TYPE],
            "text/html; charset=UTF-8"
        );
    }

    #[tokio::test]
    async fn charset_shift_jis_meta() {
        let r = Fixture::new().request("/token/meta.html", &[]).await;
        assert_eq!(r.headers()[header::CONTENT_TYPE], "text/html");
    }

    #[tokio::test]
    async fn charset_shift_jis_without_meta() {
        let r = Fixture::new().request("/token/plain.html", &[]).await;
        assert_eq!(
            r.headers()[header::CONTENT_TYPE],
            "text/html; charset=Shift_JIS"
        );
    }

    #[tokio::test]
    async fn hidden_entries_are_forbidden() {
        let fixture = Fixture::new();
        for path in [
            "/token/.env",
            "/token/.git/config",
            "/token/%2eenv",
            "/token/env-link",
        ] {
            assert_eq!(
                fixture.request(path, &[]).await.status(),
                StatusCode::FORBIDDEN,
                "{path}"
            );
        }
        assert_eq!(
            fixture
                .request("/token/.well-known/a.txt", &[])
                .await
                .status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn directory_serves_index() {
        let r = Fixture::new().request("/token/sub/", &[]).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            &axum::body::to_bytes(r.into_body(), 100).await.unwrap()[..],
            b"hello world"
        );
    }

    #[tokio::test]
    async fn referer_redirect_preserves_path_and_query() {
        let fixture = Fixture::new();
        for path in ["/assets/x.css?v=1", "/api.json", "/about.html"] {
            let r = fixture
                .request(
                    path,
                    &[("referer", "http://127.0.0.1:12345/token/sub/index.html")],
                )
                .await;
            assert_eq!(r.status(), StatusCode::TEMPORARY_REDIRECT);
            assert_eq!(r.headers()[header::LOCATION], format!("/token{path}"));
        }
    }

    #[tokio::test]
    async fn missing_or_invalid_referer_is_404() {
        let fixture = Fixture::new();
        assert_eq!(
            fixture.request("/assets/x.css", &[]).await.status(),
            StatusCode::NOT_FOUND
        );
        for referer in [
            "http://evil.test:12345/token/a",
            "http://127.0.0.1:12346/token/a",
            "https://127.0.0.1:12345/token/a",
            "http://127.0.0.1:12345/bad/a",
            "http://127.0.0.1:12345.evil.test/token/a",
        ] {
            assert_eq!(
                fixture
                    .request("/assets/x.css", &[("referer", referer)])
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
        }
    }

    #[tokio::test]
    async fn bad_host_is_forbidden() {
        let fixture = Fixture::new();
        for host in [
            "evil.test:12345",
            "127.0.0.1:12346",
            "127.0.0.1:12345.evil.test",
        ] {
            let req = Request::builder()
                .uri("/token/sub/")
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                serve(State(fixture.state.clone()), req).await.status(),
                StatusCode::FORBIDDEN
            );
        }
        let req = Request::builder()
            .uri("/token/sub/")
            .header(header::HOST, "localhost:12345")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            serve(State(fixture.state.clone()), req).await.status(),
            StatusCode::OK
        );
        let req = Request::builder()
            .uri("/token/sub/")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            serve(State(fixture.state.clone()), req).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn token_reused_per_root() {
        let fixture = Fixture::new();
        let root = fixture.dir.canonicalize().unwrap();
        assert_eq!(
            token_for_root(&fixture.state.roots, &root).unwrap(),
            "token"
        );
        let sub = root.join("sub");
        let token = token_for_root(&fixture.state.roots, &sub).unwrap();
        assert_ne!(token, "token");
        assert_eq!(token.len(), 32);
        assert_eq!(token_for_root(&fixture.state.roots, &sub).unwrap(), token);
    }

    #[tokio::test]
    async fn security_headers_on_success_and_errors() {
        let fixture = Fixture::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = ServerState {
            roots: fixture.state.roots.clone(),
            port: addr.port(),
        };
        let task = tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for path in ["/token/sub/", "/bad", "/token/%2e%2e/hosts"] {
            let r = client
                .get(format!("http://{addr}{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(r.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
            assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
            assert!(!r
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }
        let r = client
            .get(format!("http://{addr}/assets/x.css?x=1"))
            .header(
                header::REFERER,
                format!("http://{addr}/token/sub/index.html"),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(r.headers()[header::LOCATION], "/token/assets/x.css?x=1");
        assert_eq!(r.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        let r = client
            .post(format!("http://{addr}/token/sub/"))
            .header(header::HOST, "evil.test:12345")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(r.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        task.abort();
    }
}
