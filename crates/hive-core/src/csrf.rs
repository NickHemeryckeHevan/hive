//! Protection against other websites posting to this one with the visitor's cookies (CSRF).
//!
//! Browsers say where a request comes from (`Sec-Fetch-Site`, `Origin`), so no tokens are needed
//! in forms. Programs that are not browsers send neither header and are let through.

use http::{HeaderMap, Method, header};

use crate::app::{App, Component};
use crate::cors::origin_matches;
use crate::error::HttpError;
use crate::request::HookContext;

/// Refuses (403) changing requests that a browser sends from another site.
///
/// Sessions switch this on by themselves. Other origins that may post here, such as a separate
/// frontend, go in the config value `TRUSTED_ORIGINS`; [`Cors`](crate::Cors) adds its own.
#[derive(Debug, Default, Clone, Copy)]
pub struct CsrfProtect;

impl Component for CsrfProtect {
    fn register(self, app: App) -> App {
        app.before_request(|ctx: HookContext| async move {
            let reads_only = matches!(
                ctx.method,
                Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
            );
            if !reads_only
                && is_cross_origin(&ctx.headers, ctx.host(), &ctx.config().trusted_origins())
            {
                tracing::warn!(
                    origin = ctx.header("origin").unwrap_or("unknown"),
                    path = ctx.path(),
                    "blocked a request from another site; if that site is yours, add its origin \
                     to the config value TRUSTED_ORIGINS"
                );
                return Err(HttpError::forbidden(
                    "requests from another site are not allowed",
                ));
            }
            Ok(None)
        })
    }
}

/// Whether a browser sent this request from a page of another origin (not in `trusted`).
pub fn is_cross_origin(headers: &HeaderMap, host: Option<&str>, trusted: &[String]) -> bool {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    let origin = text(header::ORIGIN);
    if origin.is_some_and(|o| trusted.iter().any(|t| origin_matches(t, o))) {
        return false;
    }
    match text(header::HeaderName::from_static("sec-fetch-site")) {
        Some(site) => !matches!(site, "same-origin" | "none"),
        // Older browsers: compare the host of the page with ours.
        None => origin.is_some_and(|o| {
            let origin_host = o.split_once("://").map(|(_, h)| h);
            match (origin_host, host) {
                (Some(a), Some(b)) => !a.eq_ignore_ascii_case(b),
                _ => true,
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cross(pairs: &[(&'static str, &str)]) -> bool {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        let trusted = ["https://app.example.com".to_string()];
        is_cross_origin(&h, Some("example.com"), &trusted)
    }

    #[test]
    fn origin_rules() {
        assert!(!cross(&[]), "not a browser");
        assert!(!cross(&[("sec-fetch-site", "same-origin")]));
        assert!(cross(&[("sec-fetch-site", "cross-site")]));
        assert!(cross(&[("sec-fetch-site", "same-site")]));
        assert!(!cross(&[("origin", "https://example.com")]));
        assert!(cross(&[("origin", "https://evil.com")]));
        assert!(cross(&[("origin", "null")]));
        assert!(!cross(&[
            ("origin", "https://app.example.com"),
            ("sec-fetch-site", "same-site")
        ]));
    }
}
