//! Makes answers smaller before they are sent.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use hive_core::{
    App, Body, Component, HeaderValue, HookContext, HttpError, Response, StatusCode, header,
};

/// Below this it costs more than it saves.
const SMALLEST: u64 = 1024;
/// Larger answers are sent as they are: they would have to fit in memory first.
const LARGEST: u64 = 8 * 1024 * 1024;
/// Files are kept compressed, so each one is only done once.
const KEEP: usize = 32 * 1024 * 1024;

/// Sends text, JSON, scripts and styles compressed to browsers that can read that (all of them),
/// usually 4 to 8 times smaller: `App::new().with(Compression)`.
///
/// Images, video and other files that are compressed already are left alone, and so are live
/// events and parts of a file.
#[derive(Debug, Clone, Copy, Default)]
pub struct Compression;

impl Component for Compression {
    fn register(self, app: App) -> App {
        let kept = Arc::new(Kept::default());
        app.last(move |req, resp| {
            let kept = Arc::clone(&kept);
            async move { compress(&req, resp, &kept).await }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Encoding {
    Brotli,
    Gzip,
}

impl Encoding {
    fn name(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Gzip => "gzip",
        }
    }

    fn run(self, raw: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(raw.len() / 4);
        match self {
            Self::Brotli => {
                // 5 of 11: close to the smallest, and fast enough to do for every answer.
                let mut brotli = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
                brotli.write_all(raw)?;
            }
            Self::Gzip => {
                let level = flate2::Compression::default();
                let mut gzip = flate2::write::GzEncoder::new(&mut out, level);
                gzip.write_all(raw)?;
                gzip.finish()?;
            }
        }
        Ok(out)
    }
}

/// `Accept-Encoding: gzip, br;q=0.8`: the best one the browser takes.
fn wanted(header: &str) -> Option<Encoding> {
    let takes = |name: &str| {
        header.split(',').any(|part| {
            let mut words = part.split(';').map(str::trim);
            let is_it = words.next().is_some_and(|n| n.eq_ignore_ascii_case(name));
            let refused = words
                .filter_map(|w| w.strip_prefix("q="))
                .any(|q| q.parse::<f32>().is_ok_and(|q| q == 0.0));
            is_it && !refused
        })
    };
    if takes("br") {
        Some(Encoding::Brotli)
    } else if takes("gzip") {
        Some(Encoding::Gzip)
    } else {
        None
    }
}

fn is_text(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or_default().trim();
    let kind = kind.to_ascii_lowercase();
    if kind == "text/event-stream" {
        return false;
    }
    kind.starts_with("text/")
        || kind.ends_with("+json")
        || kind.ends_with("+xml")
        || matches!(
            kind.as_str(),
            "application/json"
                | "application/javascript"
                | "application/xml"
                | "application/wasm"
                | "application/x-ndjson"
                | "font/ttf"
                | "font/otf"
                | "image/bmp"
        )
}

async fn compress(req: &HookContext, resp: Response, kept: &Kept) -> Result<Response, HttpError> {
    let text = |name| resp.headers().get(name).and_then(|v| v.to_str().ok());
    let fits = resp.status() != StatusCode::PARTIAL_CONTENT
        && !resp.headers().contains_key(header::CONTENT_ENCODING)
        && !text(header::CACHE_CONTROL).is_some_and(|c| c.contains("no-transform"))
        && text(header::CONTENT_TYPE).is_some_and(is_text);
    if !fits {
        return Ok(resp);
    }

    let etag = text(header::ETAG).map(str::to_string);
    let said = text(header::CONTENT_LENGTH).and_then(|v| v.parse::<u64>().ok());
    let (mut head, body) = resp.into_inner().into_parts();
    let size = said.or(body.exact_size());
    // Caches must keep the versions apart, also when this browser gets the plain one.
    head.headers
        .append(header::VARY, HeaderValue::from_static("accept-encoding"));
    let back = |head, body| {
        Ok(Response::from_inner(hive_core::http::Response::from_parts(
            head, body,
        )))
    };

    let accepted = req.header("accept-encoding").and_then(wanted);
    let (Some(encoding), Some(size)) = (accepted, size) else {
        return back(head, body);
    };
    if !(SMALLEST..=LARGEST).contains(&size) {
        return back(head, body);
    }

    // With an ETag the same tag means the same content.
    let key = etag.map(|tag| (format!("{} {tag}", req.uri), encoding));
    let small = match key.as_ref().and_then(|key| kept.get(key)) {
        Some(small) => small,
        None => {
            let raw = body.collect_limited(LARGEST as usize, None).await?;
            let small = if raw.len() > 64 * 1024 {
                tokio::task::spawn_blocking(move || encoding.run(&raw)).await??
            } else {
                encoding.run(&raw)?
            };
            let small = Bytes::from(small);
            if let Some(key) = key {
                kept.put(key, small.clone());
            }
            small
        }
    };

    head.headers.insert(
        header::CONTENT_ENCODING,
        HeaderValue::from_static(encoding.name()),
    );
    head.headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(small.len()));
    // Parts are counted in the plain file, so they can't be offered for this version.
    head.headers.remove(header::ACCEPT_RANGES);
    if let Some(tag) = head.headers.get_mut(header::ETAG)
        && let Ok(raw) = tag.to_str()
        && !raw.starts_with("W/")
        && let Ok(weak) = HeaderValue::from_str(&format!("W/{raw}"))
    {
        *tag = weak; // not the same bytes any more
    }
    back(head, Body::from(small))
}

type Key = (String, Encoding);

/// Compressed files, the oldest thrown out first.
#[derive(Default)]
struct Kept(Mutex<(HashMap<Key, Bytes>, VecDeque<Key>, usize)>);

impl Kept {
    fn get(&self, key: &Key) -> Option<Bytes> {
        self.0.lock().ok()?.0.get(key).cloned()
    }

    fn put(&self, key: Key, value: Bytes) {
        let Ok(mut kept) = self.0.lock() else { return };
        let (map, order, size) = &mut *kept;
        *size += value.len();
        if let Some(old) = map.insert(key.clone(), value) {
            *size -= old.len();
        } else {
            order.push_back(key);
        }
        while *size > KEEP
            && let Some(oldest) = order.pop_front()
        {
            if let Some(gone) = map.remove(&oldest) {
                *size -= gone.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use hive_core::{Events, Json, json};
    use hive_testing::TestClient;

    use super::*;

    #[test]
    fn best_encoding() {
        assert_eq!(wanted("gzip, deflate, br, zstd"), Some(Encoding::Brotli));
        assert_eq!(wanted("gzip;q=0.5"), Some(Encoding::Gzip));
        assert_eq!(wanted("br;q=0, gzip"), Some(Encoding::Gzip));
        assert_eq!(wanted("identity"), None);
    }

    #[tokio::test]
    async fn answers_get_smaller() {
        let dir = std::env::temp_dir().join(format!("hive-compress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = "console.log('hello hive');\n".repeat(400);
        std::fs::write(dir.join("app.js"), &script).unwrap();
        std::fs::write(dir.join("photo.png"), vec![0u8; 5000]).unwrap();

        let client = TestClient::from_app(
            App::new()
                .manual_routes()
                .with(Compression)
                .with(hive_static::StaticFiles::new("/static", &dir))
                .get("/long", || async { Json(vec!["hive"; 1000]) })
                .get("/short", || async { json!({ "a": 1 }) })
                .get("/live", || async { Events::new(|_| async { Ok(()) }) }),
        );
        let get = |path: &str, accept: &str| {
            let request = client.get(path).header("accept-encoding", accept);
            request.send()
        };

        let plain = get("/long", "identity").await;
        assert_eq!(plain.header("content-encoding"), None);
        assert_eq!(plain.header("vary"), Some("accept-encoding"));

        let gzip = get("/long", "gzip").await;
        assert_eq!(gzip.header("content-encoding"), Some("gzip"));
        assert!(gzip.bytes().len() < plain.bytes().len() / 10);
        let mut text = String::new();
        flate2::read::GzDecoder::new(gzip.bytes().as_ref())
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, plain.text());

        assert_eq!(get("/short", "br").await.header("content-encoding"), None);
        assert_eq!(get("/live", "br").await.header("content-encoding"), None);
        let photo = get("/static/photo.png", "br").await;
        assert_eq!(photo.header("content-encoding"), None);

        // A file: twice the same, the second time from memory.
        for _ in 0..2 {
            let file = get("/static/app.js", "br").await;
            assert_eq!(file.header("content-encoding"), Some("br"));
            let size: usize = file.header("content-length").unwrap().parse().unwrap();
            assert_eq!(size, file.bytes().len());
            let mut text = String::new();
            brotli::Decompressor::new(file.bytes().as_ref(), 4096)
                .read_to_string(&mut text)
                .unwrap();
            assert_eq!(text, script);
        }
        // Someone who asks for a part gets that part of the plain file.
        let part = client
            .get("/static/app.js")
            .header("accept-encoding", "br")
            .header("range", "bytes=0-6")
            .send()
            .await;
        part.assert_status(206);
        assert_eq!(part.text(), "console");

        // HEAD tells the same size as GET would.
        let head = client
            .head("/static/app.js")
            .header("accept-encoding", "br");
        let head = head.send().await;
        assert_eq!(head.header("content-encoding"), Some("br"));
        assert!(head.bytes().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
