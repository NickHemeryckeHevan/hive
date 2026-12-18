//! **Hive** — a modular, Flask-inspired async Rust backend framework built on `tokio` and `hyper`.

pub use hive_core;
pub use hive_core::*;

#[cfg(feature = "macros")]
pub use hive_macros::{
    after_request, before_request, delete, errorhandler, get, head, patch, post, put, route,
};

#[cfg(feature = "sessions")]
pub use hive_session::{
    self, CookieSigner, FlashMessage, Session, SessionConfig, SessionStore, flash, session,
    try_session,
};

#[cfg(feature = "templates")]
pub use hive_templates::{
    self, RenderContext, TemplateEngine, Templates, context, render_template,
};

#[cfg(feature = "static-files")]
pub use hive_static::{self, StaticFiles, send_from_directory};

#[cfg(feature = "testing")]
pub use hive_testing::{self, TestClient, TestRequestBuilder, TestResponse};

/// Commonly used types, traits, extractors, and route macros.
pub mod prelude {
    pub use hive_core;
    pub use hive_core::{
        App, Blueprint, Body, CompiledApp, Component, Config, Cookies, Form, FromRequest,
        FromRequestParts, G, HeaderMap, HeaderName, HeaderValue, Headers, HiveError, HookContext,
        Html, HttpError, IntoResponse, Json, Method, Path, Query, Redirect, Reply, Request,
        Response, State, StatusCode, Uri, UrlFor, abort, g, json, jsonify, redirect, request,
        try_request, url_for,
    };

    #[cfg(feature = "macros")]
    pub use hive_macros::{
        after_request, before_request, delete, errorhandler, get, head, patch, post, put, route,
    };

    #[cfg(feature = "sessions")]
    pub use hive_session::{FlashMessage, Session, SessionConfig, flash, session};

    #[cfg(feature = "templates")]
    pub use hive_templates::{RenderContext, Templates, context, render_template};

    #[cfg(feature = "static-files")]
    pub use hive_static::{StaticFiles, send_from_directory};

    #[cfg(feature = "testing")]
    pub use hive_testing::{TestClient, TestResponse};
}
