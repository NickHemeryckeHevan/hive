//! **Hive** — a modular, Flask-inspired async Rust backend framework built on `tokio` and `hyper`.

pub use hive_core;
pub use hive_core::*;

#[cfg(feature = "macros")]
pub use hive_macros::{
    after_request, before_request, delete, errorhandler, get, head, patch, post, put, route,
    teardown_request, websocket,
};

#[cfg(feature = "sessions")]
pub use hive_session::{
    self, CookieSigner, FileStore, FlashMessage, MemoryStore, Session, SessionConfig, SessionData,
    SessionStore, flash, session, try_session,
};

#[cfg(feature = "templates")]
pub use hive_templates::{
    self, RenderContext, TemplateEngine, Templates, context, render_template,
};

#[cfg(feature = "static-files")]
pub use hive_static::{self, StaticFiles, send_file, send_from_directory};

#[cfg(feature = "websockets")]
pub use hive_ws::{self, Message, WebSocket, WebSocketUpgrade};

#[cfg(feature = "testing")]
pub use hive_testing::{self, TestClient, TestRequestBuilder, TestResponse, TestServer};

#[cfg(feature = "admin")]
pub use hive_admin::{self, Admin, AdminStore, ListQuery, MemoryTable, Page};
#[cfg(feature = "admin")]
pub use hive_macros::AdminModel;

/// Commonly used types, traits, extractors, and route macros.
pub mod prelude {
    pub use hive_core;
    pub use hive_core::{
        App, Blueprint, Body, CompiledApp, Component, Config, Cookies, Files, Form, FromRequest,
        FromRequestParts, G, HeaderMap, HeaderName, HeaderValue, Headers, HiveError, HookContext,
        Html, HttpError, IntoResponse, Json, Method, OrAbort, Path, Query, Redirect, Reply,
        Request, Response, State, StatusCode, Uri, UrlFor, abort, g, json, jsonify, redirect,
        request, state, try_request, url_for,
    };

    #[cfg(feature = "macros")]
    pub use hive_macros::{
        after_request, before_request, delete, errorhandler, get, head, patch, post, put, route,
        teardown_request, websocket,
    };

    #[cfg(feature = "sessions")]
    pub use hive_session::{
        FileStore, FlashMessage, MemoryStore, Session, SessionConfig, flash, session,
    };

    #[cfg(feature = "templates")]
    pub use hive_templates::{RenderContext, Templates, context, render_template};

    #[cfg(feature = "static-files")]
    pub use hive_static::{StaticFiles, send_file, send_from_directory};

    #[cfg(feature = "websockets")]
    pub use hive_ws::{self, Message, WebSocket};

    #[cfg(feature = "testing")]
    pub use hive_testing::{TestClient, TestResponse, TestServer};

    #[cfg(feature = "admin")]
    pub use hive_admin::{self, Admin, AdminStore, ListQuery, MemoryTable, Page};
    #[cfg(feature = "admin")]
    pub use hive_macros::AdminModel;
}
