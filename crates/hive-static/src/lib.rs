use std::path::{Component as PathComponent, Path as StdPath, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use hive_core::{
    App, Body, Component, HeaderMap, HeaderValue, Headers, HttpError, Method, Path, Response,
    StatusCode,
};
use http::header;
use tokio::fs;
use tokio_util::io::ReaderStream;

/// Modular component mounting a static asset directory on a Hive [`App`].
///
/// Register via `App::new().with(StaticFiles::new("/static", "static"))`.
pub struct StaticFiles {
    url_prefix: String,
    directory: PathBuf,
    endpoint: String,
    cache_control: String,
}

impl StaticFiles {
    pub fn new(url_prefix: impl Into<String>, directory: impl Into<PathBuf>) -> Self {
        Self {
            url_prefix: url_prefix.into(),
            directory: directory.into(),
            endpoint: "static".to_string(),
            cache_control: "public, max-age=3600".to_string(),
        }
    }

    pub fn endpoint(mut self, name: impl Into<String>) -> Self {
        self.endpoint = name.into();
        self
    }

    pub fn cache_control(mut self, value: impl Into<String>) -> Self {
        self.cache_control = value.into();
        self
    }
}

impl Component for StaticFiles {
    fn register(self, app: App) -> App {
        let prefix = self.url_prefix.trim_end_matches('/');
        let rule = format!("{prefix}/<path:filename>");
        let root = Arc::new(self.directory);
        let cache_control = Arc::new(self.cache_control);

        app.add_route(
            rule,
            vec![Method::GET],
            self.endpoint,
            move |Path(filename): Path<String>, Headers(headers): Headers| {
                let root = Arc::clone(&root);
                let cc = Arc::clone(&cache_control);
                async move { send_from_directory_with_cache(&root, &filename, &headers, &cc).await }
            },
        )
    }
}

/// Flask-style `send_from_directory(directory, filename)` with path-traversal protection,
/// MIME type guessing, weak ETag / `304 Not Modified`, and async streaming.
pub async fn send_from_directory(
    directory: impl AsRef<StdPath>,
    filename: &str,
    request_headers: &HeaderMap,
) -> Result<Response, HttpError> {
    send_from_directory_with_cache(
        directory.as_ref(),
        filename,
        request_headers,
        "public, max-age=3600",
    )
    .await
}

async fn send_from_directory_with_cache(
    directory: &StdPath,
    filename: &str,
    request_headers: &HeaderMap,
    cache_control: &str,
) -> Result<Response, HttpError> {
    if filename.contains('\0') {
        return Err(HttpError::bad_request("invalid filename"));
    }

    let rel = StdPath::new(filename);
    if rel.is_absolute() {
        return Err(HttpError::not_found("file not found"));
    }
    for comp in rel.components() {
        match comp {
            PathComponent::ParentDir | PathComponent::RootDir | PathComponent::Prefix(_) => {
                return Err(HttpError::not_found("file not found"));
            }
            _ => {}
        }
    }

    let canonical_root = fs::canonicalize(directory)
        .await
        .map_err(|_| HttpError::not_found("static directory not found"))?;

    let candidate = canonical_root.join(rel);
    let canonical_file = fs::canonicalize(&candidate)
        .await
        .map_err(|_| HttpError::not_found("file not found"))?;

    if !canonical_file.starts_with(&canonical_root) {
        return Err(HttpError::not_found("file not found"));
    }

    let meta = fs::metadata(&canonical_file)
        .await
        .map_err(|_| HttpError::not_found("file not found"))?;
    if !meta.is_file() {
        return Err(HttpError::not_found("file not found"));
    }

    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let etag = format!("W/\"{}-{}\"", meta.len(), mtime_secs);

    if let Some(inm) = request_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        && inm.trim() == etag
    {
        let mut resp = Response::empty(StatusCode::NOT_MODIFIED);
        if let Ok(val) = HeaderValue::from_str(&etag) {
            resp.headers_mut().insert(header::ETAG, val);
        }
        return Ok(resp);
    }

    let file = fs::File::open(&canonical_file)
        .await
        .map_err(|_| HttpError::not_found("file not found"))?;
    let stream = ReaderStream::new(file);
    let mime = mime_guess::from_path(&canonical_file).first_or_octet_stream();

    let mut resp = Response::new(Body::from_stream(stream));
    if let Ok(ct) = HeaderValue::from_str(mime.as_ref()) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cl) = HeaderValue::from_str(&meta.len().to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, cl);
    }
    if let Ok(et) = HeaderValue::from_str(&etag) {
        resp.headers_mut().insert(header::ETAG, et);
    }
    if let Ok(cc) = HeaderValue::from_str(cache_control) {
        resp.headers_mut().insert(header::CACHE_CONTROL, cc);
    }

    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_static_file_and_blocks_traversal() {
        let dir = std::env::temp_dir().join(format!("hive_static_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.css"), "body { color: #111; }").unwrap();

        let app = App::new()
            .with(StaticFiles::new("/static", &dir))
            .build()
            .unwrap();

        let req = http::Request::builder()
            .method(Method::GET)
            .uri("/static/app.css")
            .body(Body::empty())
            .unwrap();
        let resp = app.handle_http_request(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/css"
        );
        let etag = resp
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let bytes = resp.into_body().collect_bytes(1024 * 1024).await.unwrap();
        assert_eq!(bytes, "body { color: #111; }");

        // 304 Not Modified on matching If-None-Match
        let req304 = http::Request::builder()
            .method(Method::GET)
            .uri("/static/app.css")
            .header(header::IF_NONE_MATCH, etag)
            .body(Body::empty())
            .unwrap();
        let resp304 = app.handle_http_request(req304).await;
        assert_eq!(resp304.status(), StatusCode::NOT_MODIFIED);

        // Traversal attempt blocked
        let req_bad = http::Request::builder()
            .method(Method::GET)
            .uri("/static/../etc/passwd")
            .body(Body::empty())
            .unwrap();
        let resp_bad = app.handle_http_request(req_bad).await;
        assert_eq!(resp_bad.status(), StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
