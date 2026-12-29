//! Running a [`CompiledApp`] on a socket: time limits, graceful stop and startup helpers.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::{TcpListener, ToSocketAddrs};
use tracing::{debug, error, info, warn};

use crate::app::{App, CompiledApp};
use crate::error::HiveError;
use crate::request::PeerAddr;
use crate::response::Body;

impl App {
    /// Build the app and run it: see [`CompiledApp::run`].
    pub async fn run(self, addr: impl ToSocketAddrs) -> Result<(), HiveError> {
        init_logging();
        self.build()?.run(addr).await
    }
}

impl CompiledApp {
    /// Run the app on `addr`, like Flask's `app.run()`. For use in `main`:
    ///
    /// - the environment variables `HIVE_HOST` and `HIVE_PORT` replace (parts of) `addr`;
    /// - logs go to the terminal unless the program set up its own logger (`RUST_LOG` filters);
    /// - `hive routes` can ask it to print the routes instead.
    pub async fn run(self, addr: impl ToSocketAddrs) -> Result<(), HiveError> {
        init_logging();
        if std::env::var_os("HIVE_PRINT_ROUTES").is_some() {
            print!("{}", self.format_routes_table());
            return Ok(());
        }
        if let Ok(name) = std::env::var("HIVE_COMMAND") {
            return self.answer_command(&name).await;
        }
        let (host, port) = (std::env::var("HIVE_HOST"), std::env::var("HIVE_PORT"));
        if host.is_err() && port.is_err() {
            return self.serve(addr).await;
        }
        let default = tokio::net::lookup_host(addr).await?.next();
        let host = match (host, default) {
            (Ok(host), _) => host,
            (Err(_), Some(addr)) => addr.ip().to_string(),
            (Err(_), None) => "127.0.0.1".to_string(),
        };
        let port = match port {
            Ok(port) => port
                .parse()
                .map_err(|_| HiveError::Config(format!("HIVE_PORT '{port}' is not a port")))?,
            Err(_) => default.map_or(5000, |addr| addr.port()),
        };
        self.serve((host.as_str(), port)).await
    }

    /// Run a command a component added ([`App::command`]) instead of serving. The answer goes to
    /// the file in `HIVE_COMMAND_OUT`, as the app may print other things itself.
    async fn answer_command(&self, name: &str) -> Result<(), HiveError> {
        let command = self.inner().commands.get(name).ok_or_else(|| {
            HiveError::Config(format!("this app has nothing that answers `{name}`"))
        })?;
        let answer = self.scope(command(self.clone())).await;
        let answer = answer.map_err(|e| HiveError::Start(e.to_string()))?;
        match std::env::var_os("HIVE_COMMAND_OUT") {
            Some(file) => std::fs::write(file, answer)?,
            None => println!("{answer}"),
        }
        Ok(())
    }

    /// Serve HTTP/1.1 and HTTP/2 on `addr` until Ctrl+C or SIGTERM. Running requests then get
    /// `SHUTDOWN_TIMEOUT` seconds to finish; a second Ctrl+C stops at once.
    pub async fn serve(self, addr: impl ToSocketAddrs) -> Result<(), HiveError> {
        let listener = TcpListener::bind(addr).await?;
        self.serve_until(listener, shutdown_signal(), shutdown_signal())
            .await
    }

    /// Serve on a socket you opened, until `stop` completes. Running requests then get
    /// `SHUTDOWN_TIMEOUT` seconds to finish.
    pub async fn serve_on(
        self,
        listener: TcpListener,
        stop: impl Future<Output = ()>,
    ) -> Result<(), HiveError> {
        self.serve_until(listener, stop, std::future::pending())
            .await
    }

    async fn serve_until(
        self,
        listener: TcpListener,
        stop: impl Future<Output = ()>,
        stop_now: impl Future<Output = ()>,
    ) -> Result<(), HiveError> {
        self.start().await?;
        for hook in &self.inner().serve_hooks {
            let started = self.scope(hook(self.clone())).await;
            started.map_err(|e| HiveError::Start(e.to_string()))?;
        }
        info!("Running on http://{}", listener.local_addr()?);
        if self.config().debug() {
            warn!("DEBUG is on: visitors can see error details. Never use it in production.");
        }

        for note in self.notes() {
            warn!("{note}");
        }

        let header_timeout = Duration::from_secs(self.config().header_timeout());
        let mut http = AutoBuilder::new(TokioExecutor::new());
        http.http1()
            .timer(TokioTimer::new())
            .header_read_timeout(header_timeout);
        http.http2()
            .timer(TokioTimer::new())
            .keep_alive_interval(Some(Duration::from_secs(30)))
            .keep_alive_timeout(Duration::from_secs(20));

        let connections = GracefulShutdown::new();
        tokio::pin!(stop);
        loop {
            let (stream, peer) = tokio::select! {
                _ = &mut stop => break,
                accepted = listener.accept() => match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        // Often "too many open files": give connections time to close.
                        error!("failed accepting a connection: {err}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                }
            };
            let _ = stream.set_nodelay(true);

            let app = self.clone();
            let got_request = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&got_request);
            let service = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                seen.store(true, Ordering::Relaxed);
                let app = app.clone();
                async move {
                    let mut req = req.map(Body::from_hyper);
                    req.extensions_mut().insert(PeerAddr(peer));
                    Ok::<_, std::convert::Infallible>(
                        app.handle_http_request(req).await.into_inner(),
                    )
                }
            });
            let conn = http.serve_connection_with_upgrades(TokioIo::new(stream), service);
            let conn = connections.watch(conn.into_owned());

            tokio::spawn(async move {
                // Hyper's own header timeout only starts once it knows the HTTP version, so a
                // client that connects and sends (almost) nothing needs this one.
                let silent = async {
                    tokio::time::sleep(header_timeout).await;
                    if got_request.load(Ordering::Relaxed) {
                        std::future::pending::<()>().await;
                    }
                };
                tokio::select! {
                    result = conn => if let Err(err) = result {
                        debug!("connection closed with error: {err}");
                    },
                    _ = silent => debug!("closed a connection that sent no request"),
                }
            });
        }

        // Ends live events and tells background work to finish.
        self.inner().stop();
        drop(listener);
        let limit = Duration::from_secs(self.config().shutdown_timeout());
        info!("Stopping, waiting for running requests (at most {limit:?})");
        tokio::select! {
            _ = async { tokio::join!(connections.shutdown(), self.inner().tasks.wait()) } => {}
            _ = tokio::time::sleep(limit) => warn!("stopped with requests still running"),
            _ = stop_now => {}
        }
        Ok(())
    }
}

/// Without a logger, errors would vanish silently; Flask prints them too.
fn init_logging() {
    #[cfg(feature = "logging")]
    if !tracing::dispatcher::has_been_set() {
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
        let logs = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .with_writer(std::io::stderr);
        let _ = if std::env::var("HIVE_LOG_FORMAT").is_ok_and(|f| f == "json") {
            logs.json().flatten_event(true).try_init()
        } else {
            logs.with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
                .try_init()
        };
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
