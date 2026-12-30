use std::io::SeekFrom;
use std::path::{Component as PathComponent, Path as StdPath, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use hive_core::{
    App, Body, Component, HeaderMap, HttpError, Method, Path, Response, StatusCode, header,
};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

const DEFAULT_CACHE: &str = "public, max-age=3600";

/// Modular component mounting a static asset directory on a Hive [`App`].
///
/// Register via `App::new().with(StaticFiles::new("/static", "static"))`.
pub struct StaticFiles {
    url_prefix: String,
    directory: PathBuf,
    endpoint: String,
    cache_control: Option<String>,
}

impl StaticFiles {
    pub fn new(url_prefix: impl Into<String>, directory: impl Into<PathBuf>) -> Self {
        Self {
            url_prefix: url_prefix.into(),
            directory: directory.into(),
            endpoint: "static".to_string(),
            cache_control: None,
        }
    }

    pub fn endpoint(mut self, name: impl Into<String>) -> Self {
        self.endpoint = name.into();
        self
    }

    /// The `Cache-Control` header. By default an hour, or `no-cache` with `DEBUG` on so edits
    /// show at once.
    pub fn cache_control(mut self, value: impl Into<String>) -> Self {
        self.cache_control = Some(value.into());
        self
    }
}

impl Component for StaticFiles {
    fn register(self, app: App) -> App {
        let prefix = self.url_prefix.trim_end_matches('/');
        let rule = format!("{prefix}/<path:filename>");
        let root = Arc::new(self.directory);
        let cache = Arc::new(self.cache_control.unwrap_or_else(|| {
            let debug = app.config_ref().debug();
            if debug { "no-cache" } else { DEFAULT_CACHE }.to_string()
        }));

        app.add_route(
            rule,
            vec![Method::GET],
            self.endpoint,
            move |Path(filename): Path<String>| {
                let root = Arc::clone(&root);
                let cache = Arc::clone(&cache);
                async move {
                    let file = find_file(&*root, &filename).await?;
                    serve_file(&file, &cache).await
                }
            },
        )
    }
}

/// Send a file from a folder, like Flask's `send_from_directory(directory, filename)`: safe to
/// use with a name from the URL, since it never leaves the folder. Answers as [`send_file`].
///
/// ```ignore
/// #[get("/uploads/<path:name>")]
/// async fn uploaded(name: String) -> Reply {
///     send_from_directory("uploads", &name).await?
/// }
/// ```
pub async fn send_from_directory(
    directory: impl AsRef<StdPath>,
    filename: &str,
) -> Result<Response, HttpError> {
    let file = find_file(directory, filename).await?;
    serve_file(&file, DEFAULT_CACHE).await
}

/// Send a file, like Flask's `send_file(path)`. It is streamed, and the browser can ask for a
/// part of it (seeking in video, resuming a download) or whether its copy is still good.
///
/// Don't use this with a name that comes from the visitor: see [`send_from_directory`].
pub async fn send_file(path: impl AsRef<StdPath>) -> Result<Response, HttpError> {
    serve_file(path.as_ref(), DEFAULT_CACHE).await
}

fn missing<E>(_: E) -> HttpError {
    HttpError::not_found("file not found")
}

/// The path of a file in a folder, for a name that comes from the visitor. It is an error if the file
/// doesn't exist or is outside that folder.
pub async fn find_file(
    directory: impl AsRef<StdPath>,
    filename: &str,
) -> Result<PathBuf, HttpError> {
    let rel = StdPath::new(filename);
    let stays_inside = !filename.contains('\0')
        && rel
            .components()
            .all(|c| matches!(c, PathComponent::Normal(_) | PathComponent::CurDir));
    if !stays_inside {
        return Err(missing(()));
    }
    let root = fs::canonicalize(directory.as_ref())
        .await
        .map_err(missing)?;
    // Follows symlinks, so check where we end up.
    let file = fs::canonicalize(root.join(rel)).await.map_err(missing)?;
    if !file.starts_with(&root) {
        return Err(missing(()));
    }
    Ok(file)
}

async fn serve_file(path: &StdPath, cache_control: &str) -> Result<Response, HttpError> {
    let mut file = fs::File::open(path).await.map_err(missing)?;
    let meta = file.metadata().await?;
    if !meta.is_file() {
        return Err(missing(()));
    }
    let len = meta.len();
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let nanos = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let etag = format!("W/\"{len:x}-{nanos:x}\"");
    let last_modified = httpdate::fmt_http_date(modified);

    let base = |status| {
        Response::empty(status)
            .header(header::ETAG, etag.clone())
            .header(header::LAST_MODIFIED, last_modified.clone())
            .header(header::CACHE_CONTROL, cache_control)
            .header(header::ACCEPT_RANGES, "bytes")
    };

    let request = hive_core::try_request();
    let no_headers = HeaderMap::new();
    let headers = request.as_ref().map_or(&no_headers, |r| &r.headers);

    if not_modified(headers, &etag, modified) {
        return Ok(base(StatusCode::NOT_MODIFIED));
    }

    let (status, start, size) = match wanted_range(headers, len, &last_modified) {
        Range::All => (StatusCode::OK, 0, len),
        Range::Part(start, size) => (StatusCode::PARTIAL_CONTENT, start, size),
        Range::Impossible => {
            return Ok(base(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}")));
        }
    };
    if start > 0 {
        file.seek(SeekFrom::Start(start)).await?;
    }

    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mime = match mime.type_().as_str() {
        "text" => format!("{mime}; charset=utf-8"),
        _ => mime.to_string(),
    };
    let mut resp = Response::new(Body::from_stream(ReaderStream::new(file.take(size))));
    *resp.headers_mut() = base(status).headers().clone();
    let mut resp = resp
        .with_status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, size);
    if status == StatusCode::PARTIAL_CONTENT {
        let range = format!("bytes {start}-{}/{len}", start + size - 1);
        resp.set_header(header::CONTENT_RANGE, range);
    }
    Ok(resp)
}

/// Whether the copy the browser has is still good.
fn not_modified(headers: &HeaderMap, etag: &str, modified: SystemTime) -> bool {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(known) = text(header::IF_NONE_MATCH) {
        let opaque = |tag: &str| tag.trim().trim_start_matches("W/").to_string();
        return known
            .split(',')
            .any(|tag| tag.trim() == "*" || opaque(tag) == opaque(etag));
    }
    let since = text(header::IF_MODIFIED_SINCE).and_then(|v| httpdate::parse_http_date(v).ok());
    let secs = |t: SystemTime| {
        t.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    };
    since.is_some_and(|since| secs(modified) <= secs(since))
}

#[derive(Debug, PartialEq)]
enum Range {
    All,
    /// Start and size.
    Part(u64, u64),
    Impossible,
}

/// Reads `Range: bytes=0-99`, `bytes=100-` and `bytes=-100`. Anything else, such as several
/// ranges at once, gets the whole file, which is always allowed.
fn wanted_range(headers: &HeaderMap, len: u64, last_modified: &str) -> Range {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    // `If-Range`: only a part if the file is still the one the browser has the rest of.
    if text(header::IF_RANGE).is_some_and(|v| v != last_modified) {
        return Range::All;
    }
    let Some((from, to)) = text(header::RANGE)
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| v.split_once('-'))
    else {
        return Range::All;
    };
    let (from, to) = (from.trim(), to.trim());
    let (start, end) = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(start), Ok(end)) if start <= end => (start, end.min(len.saturating_sub(1))),
        (Ok(start), Err(_)) if to.is_empty() => (start, len.saturating_sub(1)),
        (Err(_), Ok(last)) if from.is_empty() => match last {
            0 => return Range::Impossible,
            _ => (len.saturating_sub(last), len.saturating_sub(1)),
        },
        _ => return Range::All,
    };
    if start >= len {
        return Range::Impossible;
    }
    Range::Part(start, end - start + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        let range = |raw: &str, len| {
            let mut h = HeaderMap::new();
            h.insert(header::RANGE, raw.parse().unwrap());
            wanted_range(&h, len, "")
        };
        assert_eq!(range("bytes=0-1", 10), Range::Part(0, 2));
        assert_eq!(range("bytes=4-", 10), Range::Part(4, 6));
        assert_eq!(range("bytes=4-99", 10), Range::Part(4, 6));
        assert_eq!(range("bytes=-3", 10), Range::Part(7, 3));
        assert_eq!(range("bytes=-99", 10), Range::Part(0, 10));
        assert_eq!(range("bytes=10-", 10), Range::Impossible);
        assert_eq!(range("bytes=0-", 0), Range::Impossible);
        assert_eq!(range("bytes=0-1,4-5", 10), Range::All);
        assert_eq!(range("bytes=5-1", 10), Range::All);
        assert_eq!(range("lines=1-2", 10), Range::All);
    }

    #[tokio::test]
    async fn serves_static_files_safely() {
        let dir = std::env::temp_dir().join(format!("hive_static_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("public")).unwrap();
        std::fs::write(dir.join("public/app.css"), "body { color: #111; }").unwrap();
        std::fs::write(dir.join("secret.txt"), "secret").unwrap();

        let app = App::new()
            .manual_routes()
            .with(StaticFiles::new("/static", dir.join("public")))
            .build()
            .unwrap();
        let get = async |path: &str, headers: &[(&str, &str)]| {
            let mut req = http::Request::builder().uri(path);
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            let resp = app
                .handle_http_request(req.body(Body::empty()).unwrap())
                .await;
            let (status, headers) = (resp.status().as_u16(), resp.headers().clone());
            let body = resp.into_body().collect_bytes(1 << 20).await.unwrap();
            let text = String::from_utf8(body.to_vec()).unwrap();
            (status, headers, text)
        };

        let (status, headers, body) = get("/static/app.css", &[]).await;
        assert_eq!((status, body.as_str()), (200, "body { color: #111; }"));
        assert_eq!(headers[header::CONTENT_TYPE], "text/css; charset=utf-8");
        let etag = headers[header::ETAG].to_str().unwrap();
        let date = headers[header::LAST_MODIFIED].to_str().unwrap();

        for (name, value) in [("if-none-match", etag), ("if-modified-since", date)] {
            let (status, _, body) = get("/static/app.css", &[(name, value)]).await;
            assert_eq!((status, body.as_str()), (304, ""), "{name}");
        }

        let (status, headers, body) = get(
            "/static/app.css",
            &[("range", "bytes=0-3"), ("if-range", date)],
        )
        .await;
        assert_eq!((status, body.as_str()), (206, "body"));
        assert_eq!(headers[header::CONTENT_RANGE], "bytes 0-3/21");
        assert_eq!(headers[header::CONTENT_LENGTH], "4");
        let (status, _, _) = get("/static/app.css", &[("range", "bytes=99-")]).await;
        assert_eq!(status, 416);

        for path in [
            "/static/../secret.txt",
            "/static/%2e%2e/secret.txt",
            "/static/..%2fsecret.txt",
            "/static//etc/passwd",
            "/static/",
        ] {
            assert_eq!(get(path, &[]).await.0, 404, "{path}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
