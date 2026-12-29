pub mod app;
pub mod auto;
pub mod background;
pub mod blueprint;
pub mod context;
pub mod cors;
pub mod csrf;
pub mod current;
pub mod doc;
pub mod error;
pub mod events;
pub mod extract;
pub mod handler;
pub mod health;
pub mod hooks;
mod lifecycle;
pub mod protect;
pub mod request;
pub mod response;
pub mod router;
pub mod schema;
mod server;
pub mod upload;

pub use app::{App, AppInner, CompiledApp, Component};
pub use auto::{AutoHook, AutoHookKind, AutoJob, AutoRoute, JobTime};
pub use background::{Outcome, background, try_app};
pub use blueprint::Blueprint;
pub use context::{Config, Cookies, G, State, TypeMap};
pub use cors::Cors;
pub use csrf::{CsrfProtect, is_cross_origin};
pub use current::{g, request, state, try_request, url_for};
pub use error::{HiveError, HttpError, OrAbort, abort, invalid};
pub use events::{EventSender, Events, Live};
pub use extract::{
    BoxFuture, Form, FromRequest, FromRequestParts, Headers, Path, PathParams, Query,
};
pub use handler::{
    ErasedHandler, Handler, IntoHandlerResult, IntoTyped, Reply, RouteSpec, into_erased, type_id_of,
};
pub use health::{Health, RequestLog};
pub use hooks::{
    IntoAfterResult, IntoBeforeResult, after_hook_from_fn, before_hook_from_fn,
    error_handler_from_fn, teardown_hook_from_fn,
};
pub use http;
pub use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
pub use protect::{RateLimit, SecurityHeaders};
pub use request::{HookContext, PeerAddr, Request, RequestInfo, RequestParts};
pub use response::{
    Body, Created, Html, IntoResponse, Json, Redirect, Response, jsonify, redirect,
};
pub use router::{ConverterKind, EndpointRegistry, RouteInfo, RoutePattern, UrlFor};
pub use schema::{Problems, Schema, Types};
pub use upload::{Files, UploadedFile};

// Used by the macros' expansions; not part of the public API.
#[doc(hidden)]
pub use inventory;
pub use serde_json::json;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn send(app: &CompiledApp, method: Method, uri: &str) -> (StatusCode, String) {
        let req = http::Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let resp = app.handle_http_request(req).await;
        let status = resp.status();
        let bytes = resp.into_body().collect_bytes(1024 * 1024).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn url_converters_and_fallback() {
        let app = App::new()
            .add_route(
                "/users/<int:id>",
                vec![Method::GET],
                "user_by_id",
                |Path(id): Path<i64>| async move { format!("id:{id}") },
            )
            .add_route(
                "/users/<string:slug>",
                vec![Method::GET],
                "user_by_slug",
                |Path(slug): Path<String>| async move { format!("slug:{slug}") },
            )
            .build()
            .unwrap();

        let (s1, b1) = send(&app, Method::GET, "/users/42").await;
        assert_eq!(s1, StatusCode::OK);
        assert_eq!(b1, "id:42");

        let (s2, b2) = send(&app, Method::GET, "/users/alice").await;
        assert_eq!(s2, StatusCode::OK);
        assert_eq!(b2, "slug:alice");

        assert_eq!(
            app.url_for("user_by_id", &[("id", "99"), ("tab", "posts")])
                .unwrap(),
            "/users/99?tab=posts"
        );
    }

    #[tokio::test]
    async fn blueprint_hooks_and_scoped_error_handler() {
        let teardown_count = Arc::new(AtomicUsize::new(0));
        let tc = Arc::clone(&teardown_count);

        let api = Blueprint::new("api")
            .url_prefix("/api")
            .before_request(|ctx| async move {
                ctx.g.set_str("trace", "from-bp");
                if ctx.headers.get("x-block").is_some() {
                    return Ok(Some(("blocked", 403).into_response()));
                }
                Ok(None)
            })
            .error_handler(404, |_ctx, err| async move {
                (format!("bp-404: {}", err.message), 404)
            })
            .add_route(
                "/items/<int:id>",
                vec![Method::GET],
                "item",
                |Path(id): Path<i64>, g: G| async move {
                    if id == 0 {
                        return Err(abort(404, "missing item"));
                    }
                    let trace = g
                        .get_value("trace")
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_default();
                    Ok(format!("{id}:{trace}"))
                },
            );

        let app = App::new()
            .register_blueprint(api)
            .after_request(|_ctx, resp| async move {
                Ok(resp.with_header(
                    HeaderName::from_static("x-powered-by"),
                    HeaderValue::from_static("hive"),
                ))
            })
            .teardown_request(move |_ctx, _err| {
                let tc = Arc::clone(&tc);
                async move {
                    tc.fetch_add(1, Ordering::SeqCst);
                }
            })
            .build()
            .unwrap();

        let (s1, b1) = send(&app, Method::GET, "/api/items/7").await;
        assert_eq!(s1, StatusCode::OK);
        assert_eq!(b1, "7:from-bp");

        let (s2, b2) = send(&app, Method::GET, "/api/items/0").await;
        assert_eq!(s2, StatusCode::NOT_FOUND);
        assert_eq!(b2, "bp-404: missing item");

        assert_eq!(teardown_count.load(Ordering::SeqCst), 2);
        assert_eq!(
            app.url_for("api.item", &[("id", "7")]).unwrap(),
            "/api/items/7"
        );
    }
}
