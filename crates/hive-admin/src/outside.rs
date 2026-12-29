//! Requests to https addresses on the public internet, and never to machines behind this server.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use hive_core::http::{Request, Uri, uri::Scheme};
use hive_core::{Method, header};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// Sends requests to other servers. It follows no redirects.
pub struct Outside {
    tls: OnceLock<Result<TlsConnector, String>>,
    /// Off only in tests, which have a server of their own.
    pub only_public: bool,
}

/// What another server answered.
pub struct Answer {
    pub status: u16,
    pub headers: header::HeaderMap,
    pub body: Bytes,
}

/// Why a request did not work, and whether another try can help.
pub struct Problem {
    pub text: String,
    pub again: bool,
}

impl Problem {
    pub fn new(text: impl Into<String>, again: bool) -> Self {
        Self {
            text: text.into(),
            again,
        }
    }

    pub fn never(text: String) -> Self {
        Self::new(text, false)
    }
}

impl Default for Outside {
    fn default() -> Self {
        Self::new()
    }
}

impl Outside {
    pub fn new() -> Self {
        Self {
            tls: OnceLock::new(),
            only_public: true,
        }
    }

    /// For a server in a test, with a certificate of its own.
    #[cfg(test)]
    pub fn trusting(roots: RootCertStore) -> Self {
        Self {
            tls: OnceLock::from(connector(roots)),
            only_public: false,
        }
    }

    /// Why nothing can be sent at all, if so.
    pub fn missing(&self) -> Option<String> {
        self.tls().err()
    }

    pub fn address(&self, text: &str) -> Result<Uri, String> {
        address(text, self.only_public)
    }

    fn tls(&self) -> Result<&TlsConnector, String> {
        let made = self.tls.get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            match roots.is_empty() {
                true => Err("The server has no certificates: install `ca-certificates`.".into()),
                false => connector(roots),
            }
        });
        made.as_ref().map_err(Clone::clone)
    }

    /// Send one request. An answer of more than `most` bytes is an error; with 0 it is only read
    /// as far as its status.
    pub async fn send(
        &self,
        method: Method,
        to: &Uri,
        headers: &[(&str, String)],
        body: Bytes,
        most: usize,
    ) -> Result<Answer, Problem> {
        let host = host_of(to).ok_or_else(|| Problem::new("the address has no host", false))?;
        let port = to.port_u16().unwrap_or(443);
        let tls = self.tls().map_err(|e| Problem::new(e, false))?;

        // Looked up once and then used, so the name can't point elsewhere a moment later.
        let found = tokio::net::lookup_host((host, port)).await;
        let addresses: Vec<SocketAddr> = found
            .map_err(|_| Problem::new("the address was not found", true))?
            .collect();
        if self.only_public && addresses.iter().any(|a| !is_public(a.ip())) {
            return Err(Problem::new(
                "the address is inside a private network",
                false,
            ));
        }
        let connect = TcpStream::connect(addresses.as_slice()).await;
        let stream = connect.map_err(|_| Problem::new("no connection", true))?;
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| Problem::new("the address has no valid host", false))?;
        let stream = tls
            .connect(name, stream)
            .await
            .map_err(|_| Problem::new("no safe connection (certificate)", true))?;
        let broke = |_| Problem::new("the connection broke", true);
        let (mut client, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(broke)?;

        let path = to.path_and_query().map_or("/", |p| p.as_str());
        let host = to.authority().map_or(host, |a| a.as_str());
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let request = request
            .body(Full::new(body))
            .map_err(|_| Problem::new("the request can't be sent", false))?;
        let answer = async {
            let answer = client.send_request(request).await.map_err(broke)?;
            let (head, body) = answer.into_parts();
            let body = match most {
                0 => Bytes::new(),
                _ => Limited::new(body, most)
                    .collect()
                    .await
                    .map_err(|e| match e.is::<LengthLimitError>() {
                        true => Problem::new("the answer is too large", false),
                        false => Problem::new("the connection broke", true),
                    })?
                    .to_bytes(),
            };
            Ok(Answer {
                status: head.status.as_u16(),
                headers: head.headers,
                body,
            })
        };
        tokio::pin!(answer);
        tokio::pin!(connection);
        // Both at once, in this task: the connection does the work, and ends with it.
        tokio::select! {
            answer = &mut answer => answer,
            _ = &mut connection => answer.await,
        }
    }
}

/// The same as `hive-db` uses, so the app has one.
#[allow(deprecated)] // only because it has no post-quantum key exchange
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn connector(roots: RootCertStore) -> Result<TlsConnector, String> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// The host without the brackets of an IPv6 address.
pub fn host_of(uri: &Uri) -> Option<&str> {
    let host = uri.host()?;
    let inside = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    Some(inside.unwrap_or(host))
}

/// Read an address people typed. A name is only looked up when something is sent.
pub fn address(text: &str, only_public: bool) -> Result<Uri, String> {
    let uri: Uri = text
        .parse()
        .map_err(|_| "This is not an address.".to_string())?;
    if uri.scheme() != Some(&Scheme::HTTPS) {
        return Err("The address must start with https://.".to_string());
    }
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err("Leave the name and password out of the address.".to_string());
    }
    let host = host_of(&uri).unwrap_or_default();
    let is_private = match host.parse::<IpAddr>() {
        Ok(ip) => !is_public(ip),
        Err(_) => host.eq_ignore_ascii_case("localhost") || host.is_empty(),
    };
    if only_public && is_private {
        return Err("This address is inside a private network.".to_string());
    }
    Ok(uri)
}

/// Whether an address is on the public internet. Everything that is not clearly so is refused:
/// this server must not be used to reach machines behind it.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = match a {
        0 | 10 | 127 | 224.. => true,
        100 => (64..128).contains(&b), // shared by providers, also used by VPNs
        169 => b == 254,               // also where clouds keep their keys
        172 => (16..32).contains(&b),
        192 => b == 168 || (b == 0 && (c == 0 || c == 2)) || (b == 88 && c == 99),
        198 => b == 18 || b == 19 || (b == 51 && c == 100),
        203 => b == 0 && c == 113,
        _ => false,
    };
    !special
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    match ip.segments() {
        // Another way to write an IPv4 address (NAT64, 6to4).
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..] => {
            is_public_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)))
        }
        [0x2001, 0..=0x1ff, ..] | [0x2001, 0xdb8, ..] | [0x3fff, 0..=0xfff, ..] => false,
        [first, ..] => (0x2000..0x4000).contains(&first),
    }
}

#[cfg(test)]
#[path = "outside_tests.rs"]
pub(crate) mod tests;
