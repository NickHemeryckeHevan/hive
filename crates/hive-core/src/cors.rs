//! Letting a frontend on another address use this app (CORS).

use http::{HeaderName, HeaderValue, Method, StatusCode, header};
use serde_json::Value;

use crate::app::{App, Component};
use crate::error::HttpError;
use crate::request::HookContext;
use crate::response::Response;

const LOCAL: [&str; 2] = ["http://localhost:*", "http://127.0.0.1:*"];

/// Which other sites may call this app from the browser:
///
/// ```ignore
/// App::new().with(Cors::allow("https://app.example.com"))
/// App::new().with(Cors::allow("https://*.example.com").and("https://partner.be"))
/// App::new().with(Cors::allow_any()) // a public API, without cookies
/// ```
///
/// Sites you name may send cookies and change things, so they are also trusted by the protection
/// against other sites ([`CsrfProtect`](crate::CsrfProtect)). With `DEBUG` on, every port of
/// `localhost` is allowed too, for the development server of your frontend.
///
/// Browsers only send a session cookie along between addresses of the same site, such as
/// `app.example.com` and `api.example.com`.
#[derive(Debug, Clone)]
pub struct Cors {
    /// Empty: everyone.
    origins: Vec<String>,
    expose: Vec<String>,
    max_age: u32,
}

impl Cors {
    /// Allow one site: `https://app.example.com`, or `https://*.example.com` for all its
    /// subdomains.
    pub fn allow(origin: impl Into<String>) -> Self {
        Self::new(vec![origin.into()])
    }

    /// Allow every site, without cookies. For APIs that anyone may use.
    pub fn allow_any() -> Self {
        Self::new(Vec::new())
    }

    fn new(origins: Vec<String>) -> Self {
        Self {
            origins,
            expose: vec!["x-request-id".into()],
            max_age: 600,
        }
    }

    /// Allow another site as well.
    pub fn and(mut self, origin: impl Into<String>) -> Self {
        self.origins.push(origin.into());
        self
    }

    /// Let scripts on those sites read this response header. Standard ones they can always read.
    pub fn expose(mut self, header: impl Into<String>) -> Self {
        self.expose.push(header.into());
        self
    }

    /// How many seconds browsers remember the permission (10 minutes by default).
    pub fn max_age(mut self, seconds: u32) -> Self {
        self.max_age = seconds;
        self
    }

    fn add_headers(&self, req: &HookContext, resp: &mut Response) {
        let any = self.origins.is_empty();
        if !any {
            // The answer differs per site, so shared caches must keep them apart.
            resp.headers_mut()
                .append(header::VARY, HeaderValue::from_static("origin"));
        }
        let Some(origin) = req.headers.get(header::ORIGIN) else {
            return;
        };
        if any {
            resp.set_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
        } else {
            let known = origin.to_str().is_ok_and(|o| {
                self.origins
                    .iter()
                    .any(|allowed| origin_matches(allowed, o))
            });
            if !known {
                return;
            }
            resp.set_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
            resp.set_header(header::ACCESS_CONTROL_ALLOW_CREDENTIALS, "true");
        }

        if is_preflight(req) {
            // Whether a method or header is fine is up to the route; here only the site counts.
            for (asked, answer) in [
                (
                    header::ACCESS_CONTROL_REQUEST_METHOD,
                    header::ACCESS_CONTROL_ALLOW_METHODS,
                ),
                (
                    header::ACCESS_CONTROL_REQUEST_HEADERS,
                    header::ACCESS_CONTROL_ALLOW_HEADERS,
                ),
            ] {
                if let Some(value) = req.headers.get(asked) {
                    resp.set_header(answer, value.clone());
                }
            }
            resp.set_header(header::ACCESS_CONTROL_MAX_AGE, self.max_age.to_string());
        } else {
            resp.set_header(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                self.expose.join(", "),
            );
        }
    }
}

/// The question a browser asks before a request that a plain form could not send.
fn is_preflight(req: &HookContext) -> bool {
    req.method == Method::OPTIONS
        && req.headers.contains_key(header::ORIGIN)
        && req
            .headers
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
}

impl Component for Cors {
    fn register(mut self, mut app: App) -> App {
        for origin in &mut self.origins {
            *origin = origin.trim_end_matches('/').to_ascii_lowercase();
        }
        if let Some(bad) = self.origins.iter().find(|o| !is_origin(o)) {
            let message = format!(
                "Cors: '{bad}' is not the address of a site; write it like https://app.example.com"
            );
            return app.fail(message);
        }
        if let Some(name) = self
            .expose
            .iter()
            .find(|name| name.parse::<HeaderName>().is_err())
        {
            let message = format!("Cors: '{name}' is not the name of a header");
            return app.fail(message);
        }
        if !self.origins.is_empty() {
            if app.config_ref().debug() {
                self.origins.extend(LOCAL.map(String::from));
            }
            let mut trusted = app.config_ref().trusted_origins();
            trusted.extend(self.origins.iter().cloned());
            let config = std::mem::take(app.config_mut());
            *app.config_mut() = config.set("TRUSTED_ORIGINS", Value::from(trusted));
        }

        let cors = std::sync::Arc::new(self);
        // Before anything else: a preflight carries no cookies, so a login check would refuse it.
        app.first(|req| async move {
            Ok(is_preflight(&req).then(|| Response::empty(StatusCode::NO_CONTENT)))
        })
        // Also on error pages, or the frontend only sees "network error".
        .last(move |req, mut resp| {
            let cors = std::sync::Arc::clone(&cors);
            async move {
                cors.add_headers(&req, &mut resp);
                Ok::<_, HttpError>(resp)
            }
        })
    }
}

/// `https://host`, `https://host:8443`, `https://*.host`, `http://localhost:*`; nothing after it.
fn is_origin(raw: &str) -> bool {
    let Some((scheme, host)) = raw.split_once("://") else {
        return false;
    };
    let host = host.strip_prefix("*.").unwrap_or(host);
    let host = host.strip_suffix(":*").unwrap_or(host);
    !scheme.is_empty() && !host.is_empty() && !host.contains(['/', '*', '?', '#', '@', ' '])
}

/// Whether `origin`, as a browser sends it, is the site `allowed` stands for.
pub fn origin_matches(allowed: &str, origin: &str) -> bool {
    let allowed = allowed.trim_end_matches('/');
    if allowed.eq_ignore_ascii_case(origin) {
        return true;
    }
    if let Some(base) = allowed.strip_suffix(":*") {
        return origin
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    }
    if let Some((scheme, domain)) = allowed.split_once("://*.") {
        let Some((their_scheme, host)) = origin.split_once("://") else {
            return false;
        };
        return their_scheme.eq_ignore_ascii_case(scheme)
            && host
                .to_ascii_lowercase()
                .strip_suffix(&domain.to_ascii_lowercase())
                .and_then(|sub| sub.strip_suffix('.'))
                .is_some_and(|sub| {
                    !sub.is_empty()
                        && sub
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
                });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        let ok = origin_matches;
        assert!(ok("https://a.be", "https://a.be"));
        assert!(!ok("https://a.be", "http://a.be"));
        assert!(!ok("https://a.be", "https://a.be.evil.com"));
        assert!(ok("https://*.a.be", "https://x.a.be"));
        assert!(ok("https://*.a.be", "https://x.y.a.be"));
        assert!(!ok("https://*.a.be", "https://a.be"));
        assert!(!ok("https://*.a.be", "https://evila.be"));
        assert!(!ok("https://*.a.be", "https://evil.com/.a.be"));
        assert!(ok("http://localhost:*", "http://localhost:5173"));
        assert!(!ok("http://localhost:*", "http://localhost:5173.evil.com"));
        assert!(!ok("http://localhost:*", "http://localhost.evil.com:80"));
        assert!(!ok("https://a.be", "null"));

        assert!(is_origin("https://a.be") && is_origin("https://*.a.be"));
        assert!(!is_origin("a.be") && !is_origin("https://a.be/path") && !is_origin("*"));
    }
}
