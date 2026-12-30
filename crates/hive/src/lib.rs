//! **Hive** — a modular, Flask-inspired async Rust backend framework built on `tokio` and `hyper`.

pub use hive_core;
pub use hive_core::*;

#[cfg(feature = "macros")]
pub use hive_macros::{
    Schema, after_request, before_request, delete, errorhandler, get, head, patch, post, put,
    route, teardown_request, websocket,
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
pub use hive_admin::{self, Admin, AdminStore, Front, ListQuery, MemoryTable, Page, admin};
#[cfg(feature = "admin")]
pub use hive_macros::AdminModel;

#[cfg(feature = "shop")]
pub use hexashop::{self, Hexashop};

#[cfg(feature = "cache")]
pub use hive_cache::{self, Cache, cache};
#[cfg(feature = "mongodb")]
pub use hive_mongo::{self, Mongo, doc, mongo};

#[cfg(feature = "compression")]
pub use hive_compress::{self, Compression};
#[cfg(any(
    feature = "backup",
    feature = "calendar",
    feature = "cookies",
    feature = "forms",
    feature = "images",
    feature = "languages",
    feature = "mail",
    feature = "privacy",
    feature = "seo",
    feature = "staging",
    feature = "tables",
    feature = "test-copy"
))]
pub use hive_extras;

#[cfg(feature = "docs")]
pub use hive_docs::{self, ApiDocs};

#[cfg(any(
    feature = "sqlite",
    feature = "postgres",
    feature = "jobs",
    feature = "shop"
))]
pub use hive_db::{self, Db, DbError, Migrations, Param, Tx, db, params};
#[cfg(any(
    feature = "sqlite",
    feature = "postgres",
    feature = "jobs",
    feature = "shop"
))]
pub use hive_macros::migrations;

#[cfg(feature = "jobs")]
pub use hive_jobs::{self, Jobs};
#[cfg(feature = "jobs")]
pub use hive_macros::{daily, every, job};

/// Commonly used types, traits, extractors, and route macros.
pub mod prelude {
    pub use hive_core;
    pub use hive_core::{
        App, Blueprint, Body, CompiledApp, Component, Config, Cookies, Cors, Created, EventSender,
        Events, Files, Form, FromRequest, FromRequestParts, G, HeaderMap, HeaderName, HeaderValue,
        Headers, Health, HiveError, HookContext, Html, HttpError, IntoResponse, Json, Live, Method,
        OrAbort, Path, Problems, Query, RateLimit, Redirect, Reply, Request, RequestLog, Response,
        Schema, SecurityHeaders, State, StatusCode, Uri, UrlFor, abort, background, g, invalid,
        json, jsonify, redirect, request, state, try_request, url_for,
    };

    #[cfg(feature = "macros")]
    pub use hive_macros::{
        Schema, after_request, before_request, delete, errorhandler, get, head, patch, post, put,
        route, teardown_request, websocket,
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
    pub use hive_admin::{self, Admin, AdminStore, Front, ListQuery, MemoryTable, Page, admin};
    #[cfg(feature = "admin")]
    pub use hive_macros::AdminModel;

    #[cfg(feature = "shop")]
    pub use hexashop::{self, Hexashop};

    #[cfg(feature = "cache")]
    pub use hive_cache::{self, Cache, cache};
    #[cfg(feature = "mongodb")]
    pub use hive_mongo::{self, Mongo, doc, mongo};

    #[cfg(feature = "compression")]
    pub use hive_compress::{self, Compression};

    #[cfg(feature = "docs")]
    pub use hive_docs::{self, ApiDocs};

    #[cfg(any(
        feature = "sqlite",
        feature = "postgres",
        feature = "jobs",
        feature = "shop"
    ))]
    pub use hive_db::{self, Db, DbError, Migrations, Param, Tx, db, params};
    #[cfg(any(
        feature = "sqlite",
        feature = "postgres",
        feature = "jobs",
        feature = "shop"
    ))]
    pub use hive_macros::migrations;

    #[cfg(feature = "jobs")]
    pub use hive_jobs::{self, Jobs};
    #[cfg(feature = "jobs")]
    pub use hive_macros::{daily, every, job};
}
