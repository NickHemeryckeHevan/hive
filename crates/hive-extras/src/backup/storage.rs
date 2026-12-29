//! The little of S3 that is needed: put, list and remove, signed with AWS signature version 4.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use hive_admin::Settings;
use hive_admin::outside::Outside;
use hive_core::Method;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

const PATIENCE: Duration = Duration::from_secs(20 * 60);
const LARGEST_ANSWER: usize = 2 * 1024 * 1024;

/// A request to a storage service.
#[derive(Debug, Clone)]
pub struct Call {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Bytes,
}

type Answer = Result<(u16, String), String>;
type Asking = std::pin::Pin<Box<dyn Future<Output = Answer> + Send>>;

/// How requests are sent.
#[derive(Clone)]
pub(super) struct Web(Arc<dyn Fn(Call) -> Asking + Send + Sync>);

impl Web {
    pub fn with<F, Fut>(send: F) -> Self
    where
        F: Fn(Call) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        Self(Arc::new(move |call| Box::pin(send(call))))
    }
}

impl Default for Web {
    fn default() -> Self {
        let outside = Arc::new(Outside::new());
        Self::with(move |call| {
            let outside = Arc::clone(&outside);
            async move {
                let to = outside.address(&call.url)?;
                let sent = outside.send(call.method, &to, &call.headers, call.body, LARGEST_ANSWER);
                let answer = tokio::time::timeout(PATIENCE, sent).await;
                let answer = answer.map_err(|_| "no answer in time".to_string())?;
                let answer = answer.map_err(|problem| problem.text)?;
                let body = String::from_utf8_lossy(&answer.body).into_owned();
                Ok((answer.status, body))
            }
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn mac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn encode(text: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    let one = |b: u8| match safe(b) {
        true => char::from(b).to_string(),
        false => format!("%{b:02X}"),
    };
    text.bytes().map(one).collect()
}

/// What is signed of a request.
struct Signed<'a> {
    method: &'a str,
    host: &'a str,
    path: &'a str,
    /// Sorted, as it is sent.
    query: &'a str,
    /// The SHA-256 of the body.
    hash: &'a str,
}

/// A place at a storage service.
pub(super) struct Storage {
    pub web: Web,
    /// Without `https://`.
    pub host: String,
    pub bucket: String,
    pub region: String,
    pub id: String,
    pub secret: String,
}

impl Storage {
    /// The place that people filled in, if they did.
    pub fn of(settings: &Settings, web: &Web) -> Option<Self> {
        let get = |key: &str| settings.get(key).trim().to_string();
        let host = get("s3-address");
        let host = host.strip_prefix("https://")?.trim_end_matches('/');
        let storage = Self {
            web: web.clone(),
            host: host.to_string(),
            bucket: get("s3-bucket"),
            region: get("s3-region"),
            id: get("s3-id"),
            secret: get("s3-secret"),
        };
        Some(storage)
    }

    /// The `Authorization` header.
    fn sign(&self, now: DateTime<Utc>, request: &Signed) -> String {
        let day = now.format("%Y%m%d").to_string();
        let moment = now.format("%Y%m%dT%H%M%SZ").to_string();
        let Signed {
            method,
            host,
            path,
            query,
            hash,
        } = request;
        let names = "host;x-amz-content-sha256;x-amz-date";
        let asked = format!(
            "{method}\n{path}\n{query}\nhost:{host}\nx-amz-content-sha256:{hash}\n\
             x-amz-date:{moment}\n\n{names}\n{hash}"
        );
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let asked = hex(&Sha256::digest(asked.as_bytes()));
        let text = format!("AWS4-HMAC-SHA256\n{moment}\n{scope}\n{asked}");
        let mut key = format!("AWS4{}", self.secret).into_bytes();
        for part in [day.as_str(), &self.region, "s3", "aws4_request"] {
            key = mac(&key, part);
        }
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={}",
            self.id,
            hex(&mac(&key, &text))
        )
    }

    async fn send(
        &self,
        method: Method,
        name: &str,
        query: &[(&str, &str)],
        body: Bytes,
    ) -> Result<String, String> {
        let mut path = format!("/{}", encode(&self.bucket));
        if !name.is_empty() {
            path = format!("{path}/{}", encode(name));
        }
        let query = query
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)));
        let mut query: Vec<String> = query.collect();
        query.sort();
        let query = query.join("&");
        // Counting a large file takes a while.
        let counted = body.clone();
        let hash = tokio::task::spawn_blocking(move || hex(&Sha256::digest(&counted))).await;
        let hash = hash.map_err(|_| "the work broke off".to_string())?;
        let now = super::now();
        let request = Signed {
            method: method.as_str(),
            host: &self.host,
            path: &path,
            query: &query,
            hash: &hash,
        };
        let signature = self.sign(now, &request);
        let query = if query.is_empty() {
            query
        } else {
            format!("?{query}")
        };
        let mut headers = vec![
            ("authorization", signature),
            ("x-amz-date", now.format("%Y%m%dT%H%M%SZ").to_string()),
            ("x-amz-content-sha256", hash),
        ];
        if !body.is_empty() {
            headers.push(("content-type", "application/octet-stream".to_string()));
        }
        let url = format!("https://{}{path}{query}", self.host);
        let call = Call {
            method,
            url,
            headers,
            body,
        };
        let (status, said) = (self.web.0)(call).await?;
        if (200..300).contains(&status) {
            return Ok(said);
        }
        let code = part(&said, "Code").unwrap_or_default();
        Err(match (status, code.as_str()) {
            (_, "NoSuchBucket") => "the storage has no such bucket".to_string(),
            (_, "SignatureDoesNotMatch") => "the secret key or the region is wrong".to_string(),
            (401 | 403, _) => format!("the storage refuses this key ({code})"),
            _ => format!("the storage answered {status} {code}"),
        })
    }

    pub async fn put(&self, name: &str, file: Bytes) -> Result<(), String> {
        let size = file.len() as u64;
        self.send(Method::PUT, name, &[], file).await?;
        // Seeing is believing.
        match self
            .list(name)
            .await?
            .iter()
            .any(|kept| *kept == (name.to_string(), size))
        {
            true => Ok(()),
            false => Err("the backup did not arrive whole".to_string()),
        }
    }

    pub async fn remove(&self, name: &str) -> Result<(), String> {
        let sent = self.send(Method::DELETE, name, &[], Bytes::new());
        sent.await.map(drop)
    }

    /// Everything that starts with this, with its size, sorted by name.
    pub async fn list(&self, start: &str) -> Result<Vec<(String, u64)>, String> {
        let query = [("list-type", "2"), ("max-keys", "1000"), ("prefix", start)];
        let xml = self.send(Method::GET, "", &query, Bytes::new()).await?;
        let mut all = found(&xml);
        all.sort();
        Ok(all)
    }
}

fn part(xml: &str, tag: &str) -> Option<String> {
    let (_, rest) = xml.split_once(&format!("<{tag}>"))?;
    let (text, _) = rest.split_once(&format!("</{tag}>"))?;
    Some(text.replace("&amp;", "&"))
}

fn found(xml: &str) -> Vec<(String, u64)> {
    let all = xml.split("<Contents>").skip(1);
    all.filter_map(|one| Some((part(one, "Key")?, part(one, "Size")?.parse().ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example in Amazon's manual, "Signature Calculations for the Authorization Header".
    #[test]
    fn signs_like_amazon() {
        let storage = Storage {
            web: Web::default(),
            host: String::new(),
            bucket: String::new(),
            region: "us-east-1".into(),
            id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        };
        let now = DateTime::parse_from_rfc3339("2013-05-24T00:00:00Z").unwrap();
        let signed = storage.sign(
            now.with_timezone(&Utc),
            &Signed {
                method: "GET",
                host: "examplebucket.s3.amazonaws.com",
                path: "/",
                query: "max-keys=2&prefix=J",
                hash: &hex(&Sha256::digest(b"")),
            },
        );
        let right = "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7";
        assert!(signed.ends_with(right), "{signed}");
    }

    #[test]
    fn reads_a_list() {
        let xml = "<ListBucketResult><Contents><Key>a&amp;b</Key><Size>12</Size></Contents>\
                   <Contents><Key>c</Key></Contents></ListBucketResult>";
        assert_eq!(found(xml), [("a&b".to_string(), 12)]);
        assert_eq!(encode("a b/ë"), "a%20b%2F%C3%AB");
    }
}
