//! Live updates to the browser over a normal request (server-sent events).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use http::header;
use serde::Serialize;
use tokio::sync::{broadcast, mpsc};

use crate::background::{Outcome, try_app};
use crate::error::HttpError;
use crate::response::{Body, IntoResponse, Response};

/// A stream of events for `new EventSource("/progress")` in the browser. It reconnects by itself.
///
/// ```ignore
/// #[get("/progress")]
/// async fn progress() -> Events {
///     Events::new(|mut out| async move {
///         for done in 0..=100 {
///             out.send(&json!({ "done": done })).await?;
///             tokio::time::sleep(Duration::from_millis(50)).await;
///         }
///         Ok(())
///     })
/// }
/// ```
///
/// The function stops when the visitor leaves or the server stops. In it `state::<T>()` works, but
/// `request()` does not: read what you need first. For news to everyone at once see [`Live`].
pub struct Events {
    receiver: mpsc::Receiver<Bytes>,
}

/// The sending side of [`Events`].
#[derive(Clone)]
pub struct EventSender {
    sender: mpsc::Sender<Bytes>,
}

impl Events {
    pub fn new<F, Fut>(run: F) -> Self
    where
        F: FnOnce(EventSender) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), HttpError>> + Send + 'static,
    {
        let (sender, receiver) = mpsc::channel(32);
        let out = EventSender {
            sender: sender.clone(),
        };
        let app = try_app();
        tokio::spawn(async move {
            let stop = async {
                match &app {
                    Some(app) => app.stopping().await,
                    None => std::future::pending().await,
                }
            };
            // A comment now and then keeps proxies from closing a quiet connection.
            let keep_open = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    if sender.send(Bytes::from_static(b":\n\n")).await.is_err() {
                        break;
                    }
                }
            };
            let work = async {
                match &app {
                    Some(app) => app.attempt(run(out)).await,
                    None => run(out).await.outcome(),
                }
            };
            tokio::select! {
                _ = stop => {}
                _ = sender.closed() => {}
                _ = keep_open => {}
                result = work => if let Err(err) = result && !sender.is_closed() {
                    tracing::error!("live events stopped: {err}");
                }
            }
        });
        Self { receiver }
    }
}

impl EventSender {
    /// Send a value as JSON; in the browser `JSON.parse(event.data)`.
    pub async fn send<T: Serialize + ?Sized>(&mut self, data: &T) -> Result<(), HttpError> {
        self.write(None, data).await
    }

    /// Send a named event, for `source.addEventListener("name", …)`.
    pub async fn send_as<T: Serialize + ?Sized>(
        &mut self,
        event: &str,
        data: &T,
    ) -> Result<(), HttpError> {
        self.write(Some(event), data).await
    }

    async fn write<T: Serialize + ?Sized>(
        &mut self,
        event: Option<&str>,
        data: &T,
    ) -> Result<(), HttpError> {
        self.raw(message(event, data)?).await
    }

    async fn raw(&mut self, message: Bytes) -> Result<(), HttpError> {
        let left = |_| HttpError::from_u16(499, "the visitor left");
        self.sender.send(message).await.map_err(left)
    }
}

/// JSON never has a bare line break in it, so one `data:` line is enough.
fn message<T: Serialize + ?Sized>(event: Option<&str>, data: &T) -> Result<Bytes, HttpError> {
    let data = serde_json::to_string(data)?;
    Ok(Bytes::from(match event {
        Some(event) => {
            let event = event.replace(['\r', '\n'], " ");
            format!("event: {event}\ndata: {data}\n\n")
        }
        None => format!("data: {data}\n\n"),
    }))
}

struct Receiving(mpsc::Receiver<Bytes>);

impl Stream for Receiving {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|item| item.map(Ok))
    }
}

impl IntoResponse for Events {
    fn into_response(self) -> Response {
        Response::new(Body::from_stream(Receiving(self.receiver)))
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-store")
            // nginx would otherwise save events up.
            .header("x-accel-buffering", "no")
    }
}

/// News for everyone who has a page open:
///
/// ```ignore
/// App::new().state(Live::new())
///
/// #[get("/live")]
/// async fn live() -> Events { state::<Live>().events() }
///
/// // anywhere else, after changing a task
/// state::<Live>().send("task", &task);
/// ```
///
/// Someone who can't keep up gets an event `missed` and should load everything again. Reaches the
/// visitors of this server only.
#[derive(Clone)]
pub struct Live {
    sender: Arc<broadcast::Sender<Bytes>>,
}

impl Default for Live {
    fn default() -> Self {
        Self::new()
    }
}

impl Live {
    pub fn new() -> Self {
        Self {
            sender: Arc::new(broadcast::Sender::new(256)),
        }
    }

    /// Tell everyone. With nobody listening this does nothing.
    pub fn send<T: Serialize + ?Sized>(&self, event: &str, data: &T) {
        match message(Some(event), data) {
            Ok(message) => drop(self.sender.send(message)),
            Err(err) => tracing::error!("Live could not send '{event}': {err}"),
        }
    }

    /// How many are listening.
    pub fn listeners(&self) -> usize {
        self.sender.receiver_count()
    }

    /// The answer for one visitor: everything sent from now on.
    pub fn events(&self) -> Events {
        let mut receiver = self.sender.subscribe();
        Events::new(|mut out| async move {
            loop {
                match receiver.recv().await {
                    Ok(message) => out.raw(message).await?,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        out.send_as("missed", &n).await?
                    }
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        })
    }
}
