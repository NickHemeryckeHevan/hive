use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;

use bytes::Bytes;
use http::{HeaderMap, Method, Uri};
use serde::de::DeserializeOwned;

use crate::context::{Config, Cookies, G, State};
use crate::error::HttpError;
use crate::request::{Request, RequestParts};
use crate::response::Json;
use crate::router::UrlFor;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Extract a value from request metadata (headers, path, query, cookies, `G`, `State<T>`, etc.)
/// without consuming the request body.
pub trait FromRequestParts: Sized + Send {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>>;
}

/// Extract a value by consuming the full [`Request`] (including its body).
pub trait FromRequest: Sized + Send {
    fn from_request(req: Request) -> BoxFuture<'static, Result<Self, HttpError>>;
}

// --- Built-in FromRequestParts extractors ---

/// Typed path parameter extractor.
///
/// Works for both single parameters (`Path<i64>`, `Path<String>`, `Path<Uuid>`)
/// and multi-parameter structs (`#[derive(Deserialize)] struct Params { id: i64, slug: String }`).
#[derive(Debug, Clone)]
pub struct Path<T>(pub T);

impl<T> Deref for Path<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: DeserializeOwned + Send + 'static> FromRequestParts for Path<T> {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        Box::pin(async move {
            // If there is exactly one parameter, try direct single-value deserialization first
            // (so `Path<i64>`, `Path<String>`, `Path<Uuid>` work naturally), then fall back
            // to map deserialization (so single-field structs work too).
            if parts.path_params.len() == 1
                && let Some((_, raw)) = parts.path_params.iter().next()
                && let Ok(val) = deserialize_single_param::<T>(raw)
            {
                return Ok(Path(val));
            }

            let mut map = serde_json::Map::with_capacity(parts.path_params.len());
            for (k, v) in &parts.path_params {
                map.insert(k.clone(), coerce_json_scalar(v));
            }
            // First try with coerced scalars (int/float/bool), then raw strings.
            if let Ok(val) = serde_json::from_value::<T>(serde_json::Value::Object(map)) {
                return Ok(Path(val));
            }

            let raw_map: serde_json::Map<String, serde_json::Value> = parts
                .path_params
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                .collect();
            serde_json::from_value::<T>(serde_json::Value::Object(raw_map))
                .map(Path)
                .map_err(|e| HttpError::bad_request(format!("invalid path parameters: {e}")))
        })
    }
}

fn deserialize_single_param<T: DeserializeOwned>(raw: &str) -> Result<T, serde_json::Error> {
    if let Ok(val) = serde_json::from_value::<T>(serde_json::Value::String(raw.to_string())) {
        return Ok(val);
    }
    serde_json::from_value::<T>(coerce_json_scalar(raw))
}

fn coerce_json_scalar(raw: &str) -> serde_json::Value {
    if let Ok(i) = raw.parse::<i64>() {
        serde_json::Value::from(i)
    } else if let Ok(u) = raw.parse::<u64>() {
        serde_json::Value::from(u)
    } else if let Ok(f) = raw.parse::<f64>() {
        if f.is_finite() {
            serde_json::Value::from(f)
        } else {
            serde_json::Value::String(raw.to_string())
        }
    } else if raw == "true" {
        serde_json::Value::Bool(true)
    } else if raw == "false" {
        serde_json::Value::Bool(false)
    } else {
        serde_json::Value::String(raw.to_string())
    }
}

/// Typed URL query string extractor (`?page=2&q=rust`).
#[derive(Debug, Clone)]
pub struct Query<T>(pub T);

impl<T> Deref for Query<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: DeserializeOwned + Send + 'static> FromRequestParts for Query<T> {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        Box::pin(async move {
            let qs = parts.query_string().unwrap_or("");
            serde_urlencoded::from_str::<T>(qs)
                .map(Query)
                .map_err(|e| HttpError::bad_request(format!("invalid query string: {e}")))
        })
    }
}

/// Request headers extractor.
#[derive(Debug, Clone)]
pub struct Headers(pub HeaderMap);

impl Deref for Headers {
    type Target = HeaderMap;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl FromRequestParts for Headers {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let headers = parts.headers.clone();
        Box::pin(async move { Ok(Headers(headers)) })
    }
}

impl FromRequestParts for Method {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let method = parts.method.clone();
        Box::pin(async move { Ok(method) })
    }
}

impl FromRequestParts for Uri {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let uri = parts.uri.clone();
        Box::pin(async move { Ok(uri) })
    }
}

impl FromRequestParts for Cookies {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let cookies = parts.cookies.clone();
        Box::pin(async move { Ok(cookies) })
    }
}

impl FromRequestParts for G {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let g = parts.g.clone();
        Box::pin(async move { Ok(g) })
    }
}

impl FromRequestParts for Config {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let cfg = parts.app.config.clone();
        Box::pin(async move { Ok(cfg) })
    }
}

impl FromRequestParts for UrlFor {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let url_for = parts.url_for();
        Box::pin(async move { Ok(url_for) })
    }
}

impl<T: Send + Sync + 'static> FromRequestParts for State<T> {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let found = parts.state::<T>();
        Box::pin(async move {
            found.map(State).ok_or_else(|| {
                HttpError::internal(format!(
                    "missing application state for type `{}`",
                    std::any::type_name::<T>()
                ))
            })
        })
    }
}

impl<T: FromRequestParts + 'static> FromRequestParts for Option<T> {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        Box::pin(async move {
            match T::from_request_parts(parts).await {
                Ok(v) => Ok(Some(v)),
                Err(_) => Ok(None),
            }
        })
    }
}

impl<T: FromRequestParts + 'static> FromRequestParts for Result<T, HttpError> {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        Box::pin(async move { Ok(T::from_request_parts(parts).await) })
    }
}

/// All path values of the matched route, by name. Used by the route macros to fill
/// plain handler arguments like `id: i64` from `<int:id>`.
#[derive(Debug, Clone, Default)]
pub struct PathParams(pub std::collections::HashMap<String, String>);

impl PathParams {
    /// Parse one path value into `T` (`i64`, `String`, `Uuid`, …).
    pub fn get<T: DeserializeOwned>(&self, name: &str) -> Result<T, HttpError> {
        let raw = self.0.get(name).ok_or_else(|| {
            HttpError::internal(format!("route has no path value named `{name}`"))
        })?;
        deserialize_single_param::<T>(raw)
            .map_err(|e| HttpError::bad_request(format!("invalid path value `{name}`: {e}")))
    }
}

impl FromRequestParts for PathParams {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let params = parts.path_params.clone();
        Box::pin(async move { Ok(PathParams(params)) })
    }
}

// --- Built-in FromRequest (body-consuming) extractors ---

impl FromRequest for Request {
    fn from_request(req: Request) -> BoxFuture<'static, Result<Self, HttpError>> {
        Box::pin(async move { Ok(req) })
    }
}

impl FromRequest for Bytes {
    fn from_request(req: Request) -> BoxFuture<'static, Result<Self, HttpError>> {
        Box::pin(async move { req.into_bytes().await })
    }
}

impl FromRequest for String {
    fn from_request(req: Request) -> BoxFuture<'static, Result<Self, HttpError>> {
        Box::pin(async move {
            let bytes = req.into_bytes().await?;
            String::from_utf8(bytes.to_vec())
                .map_err(|e| HttpError::bad_request(format!("body is not valid UTF-8: {e}")))
        })
    }
}

impl<T> Deref for Json<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: DeserializeOwned + Send + 'static> FromRequest for Json<T> {
    fn from_request(req: Request) -> BoxFuture<'static, Result<Self, HttpError>> {
        Box::pin(async move {
            let val = req.json::<T>().await?;
            Ok(Json(val))
        })
    }
}

/// The fields of an HTML form. Also reads the text fields of a `multipart/form-data` form; take
/// [`Files`](crate::Files) instead to get the uploaded files too.
#[derive(Debug, Clone)]
pub struct Form<T>(pub T);

impl<T> Deref for Form<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: DeserializeOwned + Send + 'static> FromRequest for Form<T> {
    fn from_request(req: Request) -> BoxFuture<'static, Result<Self, HttpError>> {
        Box::pin(async move {
            match req.mimetype().as_deref() {
                Some("multipart/form-data") => {
                    return crate::Files::from_request(req).await?.form().map(Form);
                }
                Some("application/x-www-form-urlencoded") | None => {}
                Some(_) => return Err(HttpError::unsupported_media_type("expected form data")),
            }
            let bytes = req.into_bytes().await?;
            serde_urlencoded::from_bytes::<T>(&bytes)
                .map(Form)
                .map_err(|e| HttpError::bad_request(format!("invalid form body: {e}")))
        })
    }
}
