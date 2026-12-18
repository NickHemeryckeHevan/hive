//! WebSocket routes, in the style of Flask-Sock: see [`WebSocket`].

use std::future::Future;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use hive_core::{
    BoxFuture, FromRequestParts, HttpError, RequestParts, Response, StatusCode, abort, header,
    is_cross_origin,
};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{
    Error as WsError, Message as WsMessage,
    handshake::derive_accept_key,
    protocol::{Role, WebSocketConfig},
};

/// One message from or to the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Bytes),
}

impl Message {
    /// The text, or `None` for a binary message.
    pub fn text(&self) -> Option<&str> {
        match self {
            Message::Text(text) => Some(text),
            Message::Binary(_) => None,
        }
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Message::Text(text.to_string())
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Message::Text(text)
    }
}

impl From<Vec<u8>> for Message {
    fn from(data: Vec<u8>) -> Self {
        Message::Binary(data.into())
    }
}

impl From<Bytes> for Message {
    fn from(data: Bytes) -> Self {
        Message::Binary(data)
    }
}

/// An open WebSocket connection. It closes when the handler returns.
///
/// ```ignore
/// #[websocket("/chat/<room>")]
/// async fn chat(mut ws: WebSocket, room: String) -> Reply {
///     ws.send(format!("Welcome to {room}")).await?;
///     while let Some(msg) = ws.recv().await {
///         ws.send(msg).await?;
///     }
/// }
/// ```
///
/// `request()`, `g()` and `session()` work in here as they were when the connection opened;
/// changes to the session are not saved, as the answer with the cookie is already sent.
pub struct WebSocket {
    inner: WebSocketStream<TokioIo<Upgraded>>,
}

impl WebSocket {
    /// The next message, or `None` when the connection is closed. Pings are answered for you.
    /// Safe to use in `tokio::select!`.
    pub async fn recv(&mut self) -> Option<Message> {
        loop {
            match self.inner.next().await? {
                Ok(WsMessage::Text(text)) => return Some(Message::Text(text.as_str().to_string())),
                Ok(WsMessage::Binary(data)) => return Some(Message::Binary(data)),
                Ok(WsMessage::Close(_)) => return None,
                Ok(_) => {}
                Err(err) => {
                    tracing::debug!("websocket ended: {err}");
                    return None;
                }
            }
        }
    }

    /// The next message read as JSON; `None` when the connection is closed.
    pub async fn recv_json<T: DeserializeOwned>(&mut self) -> Option<Result<T, HttpError>> {
        let parsed = match self.recv().await? {
            Message::Text(text) => serde_json::from_str(&text),
            Message::Binary(data) => serde_json::from_slice(&data),
        };
        Some(parsed.map_err(|e| HttpError::bad_request(format!("invalid JSON message: {e}"))))
    }

    /// Send a message. Fails when the visitor is gone; with `?` that simply ends the handler.
    pub async fn send(&mut self, message: impl Into<Message>) -> Result<(), HttpError> {
        let message = match message.into() {
            Message::Text(text) => WsMessage::text(text),
            Message::Binary(data) => WsMessage::Binary(data),
        };
        self.inner.send(message).await.map_err(|err| match err {
            WsError::ConnectionClosed | WsError::AlreadyClosed | WsError::Io(_) => {
                abort(499, "the websocket is closed")
            }
            WsError::Protocol(e) => {
                abort(499, "the websocket is closed").with_detail(e.to_string())
            }
            other => HttpError::internal(format!("websocket: {other}")),
        })
    }

    pub async fn send_json<T: Serialize>(&mut self, value: &T) -> Result<(), HttpError> {
        self.send(serde_json::to_string(value)?).await
    }
}

/// Extractor behind `#[websocket]`: a request that asks to become a WebSocket.
///
/// Refuses (403) pages of other sites, since browsers send cookies along with them; allow your
/// own other origins with the config value `TRUSTED_ORIGINS`.
pub struct WebSocketUpgrade {
    on_upgrade: OnUpgrade,
    accept: String,
    config: WebSocketConfig,
}

impl WebSocketUpgrade {
    /// Answer the request and run `handler` with the open connection.
    pub fn run<F, Fut>(self, handler: F) -> Response
    where
        F: FnOnce(WebSocket) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Response, HttpError>> + Send + 'static,
    {
        let request = hive_core::try_request();
        let task = async move {
            let io = match self.on_upgrade.await {
                Ok(io) => TokioIo::new(io),
                Err(err) => return tracing::debug!("websocket did not open: {err}"),
            };
            let inner = WebSocketStream::from_raw_socket(io, Role::Server, Some(self.config)).await;
            if let Err(err) = handler(WebSocket { inner }).await
                && err.status.is_server_error()
            {
                tracing::error!("websocket handler failed: {err}");
            }
        };
        match request {
            Some(ctx) => tokio::spawn(hive_core::current::scope(ctx, task)),
            None => tokio::spawn(task),
        };

        Response::empty(StatusCode::SWITCHING_PROTOCOLS)
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_ACCEPT, self.accept)
    }
}

impl FromRequestParts for WebSocketUpgrade {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let upgrade = check(parts);
        Box::pin(async move { upgrade })
    }
}

fn check(parts: &RequestParts) -> Result<WebSocketUpgrade, HttpError> {
    let text = |name: header::HeaderName| parts.headers.get(name).and_then(|v| v.to_str().ok());
    let asks = text(header::UPGRADE).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        && text(header::CONNECTION).is_some_and(|v| {
            v.split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("upgrade"))
        });
    let on_upgrade = parts.extensions.get::<OnUpgrade>();
    let (true, Some(on_upgrade)) = (asks, on_upgrade) else {
        return Err(
            abort(426, "this address only takes WebSocket connections").with_header(
                header::UPGRADE,
                header::HeaderValue::from_static("websocket"),
            ),
        );
    };
    if text(header::SEC_WEBSOCKET_VERSION) != Some("13") {
        return Err(
            HttpError::bad_request("unsupported WebSocket version").with_header(
                header::SEC_WEBSOCKET_VERSION,
                header::HeaderValue::from_static("13"),
            ),
        );
    }
    let key = text(header::SEC_WEBSOCKET_KEY)
        .filter(|key| BASE64.decode(key).is_ok_and(|raw| raw.len() == 16))
        .ok_or_else(|| HttpError::bad_request("invalid Sec-WebSocket-Key"))?;

    let config = parts.config();
    if is_cross_origin(
        &parts.headers,
        text(header::HOST),
        &config.trusted_origins(),
    ) {
        return Err(HttpError::forbidden(
            "connections from another site are not allowed",
        ));
    }

    let max = config.max_content_length();
    Ok(WebSocketUpgrade {
        accept: derive_accept_key(key.as_bytes()),
        on_upgrade: (*on_upgrade).clone(),
        config: WebSocketConfig::default()
            .max_message_size(Some(max))
            .max_frame_size(Some(max)),
    })
}
