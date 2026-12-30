//! Small things that more than one plugin needs.
#![allow(dead_code, reason = "which ones are used depends on the features")]

use std::time::{SystemTime, UNIX_EPOCH};

use hive_core::{Response, header};

/// Safe in HTML and XML, also inside quotes.
pub fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;").replace('"', "&quot;")
}

/// `https://example.com`, without a page.
pub fn is_site(text: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || ".-:".contains(c);
    let host = text
        .strip_prefix("https://")
        .or(text.strip_prefix("http://"));
    host.is_some_and(|host| !host.is_empty() && host.chars().all(fits))
}

/// `/a/page` of this site.
pub fn is_path(path: &str) -> bool {
    path.starts_with('/') && !path.starts_with("//") && !path.contains([' ', '#', '\\'])
}

/// Good enough to send something to: one `@`, a name before it and a domain after it.
pub fn is_email(text: &str) -> bool {
    let fits = |c: char| !c.is_whitespace() && !c.is_control() && !"@,;<>\"()".contains(c);
    text.len() <= 254
        && text.split_once('@').is_some_and(|(name, domain)| {
            let dotted = domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.');
            !name.is_empty() && dotted && name.chars().all(fits) && domain.chars().all(fits)
        })
}

/// Seconds since 1970.
pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

/// A file that is part of this crate. `kind` is `text/css`, `text/javascript` or `text/html`.
pub fn file(text: impl Into<String>, kind: &str) -> Response {
    Response::new(text.into())
        .header(header::CONTENT_TYPE, format!("{kind}; charset=utf-8"))
        .header(header::CACHE_CONTROL, "public, max-age=300")
}

/// A page of a plugin with the look of the panel. `body` is HTML.
pub fn panel_page(title: &str, body: &str) -> Response {
    page(title, "../panel.css", "hive-admin", body)
}

/// A page for visitors.
pub fn page(title: &str, css: &str, class: &str, body: &str) -> Response {
    let title = escape(title);
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <link rel=\"stylesheet\" href=\"{css}\"></head><body class=\"{class}\">{body}</body></html>"
    );
    Response::new(html)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert!(is_email("ada@example.com"));
        for wrong in [
            "ada",
            "@a.b",
            "a@b",
            "a b@c.d",
            "a@b.c\r\nBcc: x@y.z",
            "a@.b",
            "a@b@c.d",
        ] {
            assert!(!is_email(wrong), "{wrong}");
        }
        assert!(is_site("https://a.example:81") && !is_site("https://a.example/x"));
        assert!(is_path("/a") && !is_path("//a") && !is_path("a"));
    }
}
