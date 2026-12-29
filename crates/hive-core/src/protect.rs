//! Security headers and a limit on how often someone may call.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http::{HeaderValue, Method, header};

use crate::app::{App, Component};
use crate::error::abort;
use crate::request::HookContext;
use crate::response::Response;

/// Headers that make browsers stricter: no guessing of file types, no showing this site inside
/// another one, no full addresses to other sites. A header your handler sets itself is kept.
///
/// ```ignore
/// App::new().with(SecurityHeaders::new().https().csp("default-src 'self'"))
/// ```
#[derive(Debug, Clone, Default)]
pub struct SecurityHeaders {
    https: bool,
    csp: Option<String>,
    framed: bool,
}

impl SecurityHeaders {
    pub fn new() -> Self {
        Self::default()
    }

    /// Tell browsers to only ever use https for this site (HSTS, for a year). They remember it, so
    /// switch this on once https works for good.
    pub fn https(mut self) -> Self {
        self.https = true;
        self
    }

    /// The `Content-Security-Policy`: where scripts, styles and images may come from.
    pub fn csp(mut self, policy: impl Into<String>) -> Self {
        self.csp = Some(policy.into());
        self
    }

    /// Let other sites show this one in a frame, for example a form to embed.
    pub fn allow_framing(mut self) -> Self {
        self.framed = true;
        self
    }
}

impl Component for SecurityHeaders {
    fn register(self, app: App) -> App {
        let mut headers = vec![
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::REFERRER_POLICY,
                HeaderValue::from_static("strict-origin-when-cross-origin"),
            ),
        ];
        if !self.framed {
            headers.push((
                header::X_FRAME_OPTIONS,
                HeaderValue::from_static("SAMEORIGIN"),
            ));
        }
        if self.https {
            headers.push((
                header::STRICT_TRANSPORT_SECURITY,
                HeaderValue::from_static("max-age=31536000"),
            ));
        }
        if let Some(csp) = self.csp {
            match HeaderValue::from_str(&csp) {
                Ok(value) => headers.push((header::CONTENT_SECURITY_POLICY, value)),
                Err(_) => {
                    return app.fail("SecurityHeaders: the csp has characters a header can't have");
                }
            }
        }
        let headers = Arc::new(headers);
        app.last(move |_, mut resp| {
            let headers = Arc::clone(&headers);
            async move {
                for (name, value) in headers.iter() {
                    resp.headers_mut()
                        .entry(name)
                        .or_insert_with(|| value.clone());
                }
                let mut inner = resp.into_inner();
                if let Some(CspHosts(hosts)) = inner.extensions_mut().remove() {
                    widen_csp(inner.headers_mut(), &hosts);
                }
                Ok(Response::from_inner(inner))
            }
        })
    }
}

/// On a response: hosts that [`SecurityHeaders`] adds to its policy, just for this page.
#[doc(hidden)]
#[derive(Clone)]
pub struct CspHosts(pub Vec<String>);

/// Let the policy in these headers, if there is one, also load from `hosts`
/// (`https://widget.example.com`).
#[doc(hidden)]
pub fn widen_csp(headers: &mut http::HeaderMap, hosts: &[String]) {
    const NEEDED: [&str; 6] = [
        "script-src",
        "connect-src",
        "img-src",
        "frame-src",
        "style-src",
        "font-src",
    ];
    let old = headers.get(header::CONTENT_SECURITY_POLICY);
    let Some(old) = old.and_then(|v| v.to_str().ok()) else {
        return;
    };
    let mut parts: Vec<(String, Vec<String>)> = old
        .split(';')
        .filter_map(|part| {
            let mut words = part.split_whitespace().map(str::to_string);
            Some((words.next()?.to_ascii_lowercase(), words.collect()))
        })
        .collect();
    let default = parts.iter().find(|(name, _)| name == "default-src");
    let default = default.map(|(_, from)| from.clone());
    for name in NEEDED {
        // Without its own rule it follows `default-src`; without that everything is allowed.
        if !parts.iter().any(|(n, _)| n == name) {
            match &default {
                Some(from) => parts.push((name.to_string(), from.clone())),
                None => continue,
            }
        }
        // `script-src-elem` goes before `script-src`.
        let exact = format!("{name}-elem");
        for (_, from) in parts.iter_mut().filter(|(n, _)| n == name || *n == exact) {
            from.retain(|source| source != "'none'");
            from.extend(hosts.iter().cloned());
        }
    }
    let new: Vec<String> = parts
        .iter()
        .map(|(name, from)| format!("{name} {}", from.join(" ")).trim().to_string())
        .collect();
    if let Ok(new) = HeaderValue::from_str(&new.join("; ")) {
        headers.insert(header::CONTENT_SECURITY_POLICY, new);
    }
}

type Key = Arc<dyn Fn(&HookContext) -> Option<String> + Send + Sync>;

/// Answers 429 when one visitor calls too often. Add several for different parts:
///
/// ```ignore
/// App::new()
///     .with(RateLimit::per_minute(300))
///     .with(RateLimit::per_minute(5).path("/login").method(Method::POST))
/// ```
///
/// Visitors are told apart by IP address; behind a proxy set `TRUSTED_PROXIES`. Unused turns come
/// back evenly: after a burst of 5 with `per_minute(5)`, the next one is free 12 seconds later.
/// Each server counts for itself.
#[derive(Clone)]
pub struct RateLimit {
    max: u32,
    per: Duration,
    path: Option<String>,
    method: Option<Method>,
    key: Option<Key>,
}

impl RateLimit {
    /// `max` requests in `per`.
    pub fn new(max: u32, per: Duration) -> Self {
        Self {
            max,
            per,
            path: None,
            method: None,
            key: None,
        }
    }

    pub fn per_second(max: u32) -> Self {
        Self::new(max, Duration::from_secs(1))
    }

    pub fn per_minute(max: u32) -> Self {
        Self::new(max, Duration::from_secs(60))
    }

    pub fn per_hour(max: u32) -> Self {
        Self::new(max, Duration::from_secs(3600))
    }

    /// Only count requests to this path and everything below it.
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Only count this method, such as the POST of a login form.
    pub fn method(mut self, method: Method) -> Self {
        self.method = Some(method);
        self
    }

    /// Count per something else than the IP address, such as an API key. `None` isn't limited.
    pub fn by(
        mut self,
        key: impl Fn(&HookContext) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.key = Some(Arc::new(key));
        self
    }

    fn applies(&self, req: &HookContext) -> bool {
        let path_ok = self.path.as_deref().is_none_or(|limited| {
            // The router reads `%6Cogin` as `login`, so this must too.
            let path = percent_encoding::percent_decode_str(req.path()).decode_utf8_lossy();
            path.strip_prefix(limited.trim_end_matches('/'))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        path_ok && self.method.as_ref().is_none_or(|m| *m == req.method)
    }
}

impl Component for RateLimit {
    fn register(self, app: App) -> App {
        if self.max == 0 || self.per.is_zero() {
            return app.fail("RateLimit: allow at least 1 request, in a time longer than 0");
        }
        let counter = Arc::new(Counter::new(self.max, self.per));
        let own_key = self.key.is_some();
        let hook = move |req: HookContext| {
            let result = match &self.key {
                _ if !self.applies(&req) || is_health_check(&req) => Ok(()),
                Some(key) => key(&req).map_or(Ok(()), |key| counter.take(key, Instant::now())),
                None => {
                    warn_about_proxy(&req);
                    let key = req.remote_addr.map(visitor).unwrap_or_default();
                    counter.take(key, Instant::now())
                }
            };
            async move {
                result.map(|()| None).map_err(|wait| {
                    let seconds = wait.as_secs_f64().ceil().max(1.0) as u64;
                    abort(429, "Too many requests, try again later")
                        .with_header(header::RETRY_AFTER, HeaderValue::from(seconds))
                })
            }
        };
        // Your own key may need the session, which is only there after the first hooks.
        if own_key {
            app.before_request(hook)
        } else {
            app.first(hook)
        }
    }
}

fn is_health_check(req: &HookContext) -> bool {
    req.endpoint
        .as_deref()
        .is_some_and(|name| name == crate::health::LIVE || name == crate::health::READY)
}

/// One home or office usually has a whole IPv6 /64, so count that as one visitor.
#[doc(hidden)]
pub fn visitor(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("{:x?}", &ip.segments()[..4]),
    }
}

fn warn_about_proxy(req: &HookContext) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if req.config().trusted_proxies() == 0
        && req.headers.contains_key("x-forwarded-for")
        && !WARNED.swap(true, Ordering::Relaxed)
    {
        tracing::warn!(
            "RateLimit: requests come through a proxy, so all visitors may count as one; set \
             TRUSTED_PROXIES to the number of proxies in front of the app"
        );
    }
}

/// For each visitor only one moment is kept: when all their turns are back. Every request moves
/// it `per / max` further, and it may lie at most `per` ahead.
#[doc(hidden)]
pub struct Counter {
    step: Duration,
    per: Duration,
    seen: Mutex<HashMap<String, Instant>>,
}

impl Counter {
    pub fn new(max: u32, per: Duration) -> Self {
        Self {
            step: per / max,
            per,
            seen: Mutex::new(HashMap::new()),
        }
    }

    /// Use one turn, or `Err` with how long to wait.
    pub fn take(&self, key: String, now: Instant) -> Result<(), Duration> {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.len() >= 10_000 && seen.len() == seen.capacity() {
            seen.retain(|_, full| *full > now);
        }
        let full = seen.get(&key).copied().unwrap_or(now).max(now);
        let next = full + self.step;
        let ahead = next - now;
        // Rounding `per / max` may leave a few nanoseconds.
        if ahead > self.per + Duration::from_micros(1) {
            return Err(ahead - self.per);
        }
        seen.insert(key, next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn more_hosts_in_a_policy() {
        let widen = |policy: &'static str| {
            let mut headers = http::HeaderMap::new();
            headers.insert("content-security-policy", HeaderValue::from_static(policy));
            widen_csp(&mut headers, &["https://a.example".to_string()]);
            headers["content-security-policy"]
                .to_str()
                .unwrap()
                .to_string()
        };
        let new = widen("default-src 'self'; img-src * ; frame-src 'none'; base-uri 'none'");
        assert!(
            new.starts_with("default-src 'self'; img-src * https://a.example;"),
            "{new}"
        );
        assert!(
            new.contains("; frame-src https://a.example; base-uri 'none';"),
            "{new}"
        );
        assert!(
            new.contains("; script-src 'self' https://a.example"),
            "{new}"
        );
        assert_eq!(
            widen("base-uri 'none'"),
            "base-uri 'none'",
            "it was open already"
        );
        let new = widen("script-src 'self'; script-src-elem 'self'; upgrade-insecure-requests");
        assert!(
            new.contains("script-src-elem 'self' https://a.example"),
            "{new}"
        );
        assert!(new.ends_with("upgrade-insecure-requests"), "{new}");
    }

    #[test]
    fn turns_come_back() {
        let counter = Counter::new(3, Duration::from_secs(60));
        let start = Instant::now();
        let take =
            |who: &str, secs: u64| counter.take(who.into(), start + Duration::from_secs(secs));
        for _ in 0..3 {
            assert!(take("a", 0).is_ok());
        }
        let wait = take("a", 0).unwrap_err();
        assert!((19..=20).contains(&wait.as_secs()), "{wait:?}");
        assert!(take("b", 0).is_ok(), "someone else still can");
        assert!(take("a", 21).is_ok());
        assert!(take("a", 21).is_err());
        for _ in 0..3 {
            assert!(take("a", 200).is_ok(), "never more than 3 saved up");
        }
        assert!(take("a", 200).is_err());
    }
}
