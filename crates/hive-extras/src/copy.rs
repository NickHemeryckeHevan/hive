//! A second copy of the site to try things in.

use std::fmt::Write;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use hive_admin::{
    Ctx, JsonFile, Need, Plugin, PluginInfo, PluginStore, Screen, Setting, Settings, Wrong, admin,
};
use hive_core::{
    Form, FromRequest, HttpError, IntoResponse, Method, Redirect, Reply, Request, Response, abort,
    request,
};
use hive_db::{Db, params};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use crate::util::{escape, panel_page};

const KEY: &str = "copy";
/// Set in the copy only.
const MARK: &str = "HIVE_TEST_COPY";
/// In the folder of a copy, so nothing else is ever erased.
const SIGN: &str = "this-is-a-test-copy";
const PLUGINS: &str = "data/admin-plugins.json";

/// Whether this is the test copy of the site. Your own code can leave things out there, such as real
/// payments.
pub fn is_test_copy() -> bool {
    std::env::var_os(MARK).is_some()
}

/// Makes a copy of the site and its data, and starts it next to the real one, at a port of its own.
/// What people do there changes nothing on the site.
///
/// ```ignore
/// Admin::new().plugin(
///     TestCopy::new("data/test") // where the copy is kept
///         .database(db.clone())
///         .files("data/uploads") // copied
///         .reads("static")       // the same files, as nobody changes them
///         .env("PAYMENT_KEY", ""), // other settings than the real site has
/// )
/// ```
///
/// It is this same program in a folder of its own, so it finds everything by names without a `/` in front.
/// Plugins that send something or cost money are off in it, and every secret in the panel is left out.
/// Only people who log in to the panel can see it.
pub struct TestCopy {
    folder: PathBuf,
    databases: Vec<Db>,
    files: Vec<PathBuf>,
    reads: Vec<PathBuf>,
    env: Vec<(String, String)>,
    running: tokio::sync::Mutex<Option<Child>>,
}

fn internal(why: impl std::fmt::Display) -> HttpError {
    abort(500, format!("The copy was not made: {why}."))
}

/// `data/app.db`, and not `/srv/app.db` or `../app.db`.
fn stays_inside(path: &Path) -> bool {
    let mut parts = path.components();
    parts.all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

fn copy_all(from: &Path, to: &Path, skip: &Path) -> io::Result<()> {
    if from.canonicalize().ok().as_deref() == Some(skip) {
        return Ok(());
    }
    let about = std::fs::symlink_metadata(from)?;
    if about.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()), skip)?;
        }
    } else if about.is_file() {
        if let Some(folder) = to.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::copy(from, to)?;
    }
    Ok(())
}

impl TestCopy {
    /// The folder the copy is made in. It is erased and made again for every copy.
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        if is_test_copy() {
            // The real site holds the other end. When that stops, however it does, so does this one.
            std::thread::spawn(|| {
                let _ = io::stdin().read_to_end(&mut Vec::new());
                std::process::exit(0);
            });
        }
        Self {
            folder: folder.into(),
            databases: Vec::new(),
            files: Vec::new(),
            reads: Vec::new(),
            env: Vec::new(),
            running: tokio::sync::Mutex::new(None),
        }
    }

    /// Copy this database. Only SQLite. Name every database that the app uses.
    ///
    /// # Panics
    /// In the copy, if it would use the real one.
    pub fn database(mut self, db: Db) -> Self {
        if is_test_copy() {
            let inside = db.file().is_some_and(stays_inside);
            assert!(inside, "the test copy would use the real database");
        }
        self.databases.push(db);
        self
    }

    /// Copy a file or folder that the app changes. A path without a `/` in front.
    pub fn files(mut self, path: impl Into<PathBuf>) -> Self {
        self.files.push(path.into());
        self
    }

    /// A folder that the app only reads, such as `static` or `templates`. It is not copied.
    pub fn reads(mut self, path: impl Into<PathBuf>) -> Self {
        self.reads.push(path.into());
        self
    }

    /// Give the copy another value for an environment variable, such as the key of a test account.
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }

    /// Where a database goes in the copy. The one of `DATABASE_URL` can be anywhere, as the copy gets
    /// another address for it.
    fn place(db: &Db) -> Result<(PathBuf, bool), HttpError> {
        let own = std::env::var("DATABASE_URL").unwrap_or_default();
        let own = own
            .strip_prefix("sqlite:")
            .map(|own| own.strip_prefix("//").unwrap_or(own));
        let Some(file) = db.file() else {
            return Err(abort(
                400,
                "Only a database of SQLite in a file can be copied.",
            ));
        };
        if own.is_some_and(|own| Path::new(own) == file) {
            let name = file.file_name().unwrap_or("app.db".as_ref());
            return Ok((Path::new("data").join(name), true));
        }
        match stays_inside(file) {
            true => Ok((file.to_path_buf(), false)),
            false => Err(abort(
                400,
                format!(
                    "The copy would use the real database {}. Name it without the folder in front, or \
                 use DATABASE_URL.",
                    file.display()
                ),
            )),
        }
    }

    async fn make(&self, settings: &Settings) -> Result<String, HttpError> {
        let mut running = self.running.lock().await;
        stop(&mut running).await;
        let folder = self.folder.clone();
        let sign = folder.join(SIGN);
        if folder.exists() && !sign.exists() {
            let text = format!("The folder {} holds something else.", folder.display());
            return Err(abort(409, text));
        }
        let mut env = Vec::new();
        let mut places = Vec::new();
        for db in &self.databases {
            let (place, by_env) = Self::place(db)?;
            if by_env {
                env.push((
                    "DATABASE_URL".to_string(),
                    format!("sqlite:{}", place.display()),
                ));
            }
            places.push((db, folder.join(place)));
        }
        for path in self.files.iter().chain(&self.reads) {
            if !stays_inside(path) {
                let text = format!("Name {} without a / in front.", path.display());
                return Err(abort(400, text));
            }
        }

        let (files, reads) = (self.files.clone(), self.reads.clone());
        let made = move || -> io::Result<()> {
            if folder.exists() {
                std::fs::remove_dir_all(&folder)?;
            }
            let mut new = std::fs::DirBuilder::new();
            new.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
            new.create(folder.join("data"))?;
            std::fs::write(folder.join(SIGN), "")?;
            let skip = folder.canonicalize()?;
            for path in files.iter().filter(|path| path.exists()) {
                copy_all(path, &folder.join(path), &skip)?;
            }
            for path in reads.iter().filter(|path| path.exists()) {
                let (real, here) = (path.canonicalize()?, folder.join(path));
                if let Some(parent) = here.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                #[cfg(unix)]
                std::os::unix::fs::symlink(real, here)?;
                #[cfg(not(unix))]
                copy_all(&real, &here, &skip)?;
            }
            Ok(())
        };
        let made = tokio::task::spawn_blocking(made).await.map_err(internal)?;
        made.map_err(internal)?;
        for (db, to) in &places {
            if let Some(parent) = to.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(internal)?;
            }
            db.run("VACUUM INTO $1", params![to.display().to_string()])
                .await?;
            empty(to, settings).await?;
        }
        let mut plugins = admin().plugins_for_a_copy();
        plugins.plugins.entry(KEY.to_string()).or_default().on = true;
        JsonFile::new(self.folder.join(PLUGINS))
            .save(&plugins)
            .await?;

        let port = settings.number("port").unwrap_or(5001.0) as u16;
        let program = std::env::current_exe().map_err(internal)?;
        let log = std::fs::File::create(self.folder.join("log.txt")).map_err(internal)?;
        let mut child = Command::new(program)
            .args(std::env::args_os().skip(1))
            .current_dir(&self.folder)
            .env(MARK, "1")
            .env("HIVE_PORT", port.to_string())
            .env("HIVE_ADMIN_PLUGINS_FILE", PLUGINS)
            .envs(env)
            .envs(self.env.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(log.try_clone().map_err(internal)?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .map_err(internal)?;
        match is_closed(&mut child, port).await {
            Ok(()) => {
                *running = Some(child);
                Ok("The copy is ready.".to_string())
            }
            Err(why) => {
                let _ = child.kill().await;
                let log = self.folder.join("log.txt");
                Err(abort(
                    502,
                    format!("The copy did not start: {why}. Look in {}.", log.display()),
                ))
            }
        }
    }

    async fn page(&self, ctx: &Ctx, said: Option<Result<String, String>>) -> Response {
        let mut html = String::new();
        let _ = match &said {
            Some(Ok(done)) => write!(
                html,
                "<p class=\"notice\" role=\"status\">{}</p>",
                escape(done)
            ),
            Some(Err(why)) => write!(
                html,
                "<p class=\"problem\" role=\"alert\">{}</p>",
                escape(why)
            ),
            None => Ok(()),
        };
        if is_test_copy() {
            html.push_str(
                "<p>This is the test copy. Nothing you do here changes the real site.</p>",
            );
            return panel_page("Test copy", &html);
        }
        let mut running = self.running.lock().await;
        let on = running
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        let port = ctx.number("port").unwrap_or(5001.0);
        let own = ctx.get("address").trim().to_string();
        let address = match own.is_empty() {
            true => {
                let host = request().host().unwrap_or("localhost").to_string();
                let name = host
                    .rsplit_once(':')
                    .map_or(host.as_str(), |(name, _)| name);
                format!("http://{name}:{port}/")
            }
            false => own,
        };
        let again = if on { "Make a new copy" } else { "Make a copy" };
        if on {
            let address = escape(&address);
            let _ = write!(
                html,
                "<p>The copy is running: <a href=\"{address}\" target=\"_blank\" rel=\"noopener\">{address}</a>. You log in there as you do here.</p>"
            );
        }
        let _ = write!(
            html,
            "<form method=\"post\" action=\"page\" class=\"actions\"><button class=\"main\" name=\"do\" value=\"make\">{again}</button>"
        );
        if on {
            html.push_str("<button name=\"do\" value=\"stop\">Stop it</button>");
        }
        html.push_str("</form><p class=\"note\">A new copy starts with the data of the site as it is now. What was tried in the old one is gone. The copy also stops when the site does.</p>");
        panel_page("Test copy", &html)
    }
}

async fn stop(running: &mut Option<Child>) {
    if let Some(mut child) = running.take() {
        let _ = child.kill().await;
    }
}

/// Erase the tables that people named: there is no need for real customers in a copy.
async fn empty(file: &Path, settings: &Settings) -> Result<(), HttpError> {
    let db = Db::open(format!("sqlite:{}", file.display())).max_connections(1);
    let sql = "SELECT name FROM sqlite_master WHERE type = 'table'";
    #[derive(Deserialize)]
    struct Table {
        name: String,
    }
    let tables: Vec<Table> = db.all(sql, params![]).await?;
    let mut any = false;
    for wanted in settings.get("empty").lines().map(str::trim) {
        if let Some(table) = tables.iter().find(|t| t.name == wanted) {
            let name = table.name.replace('"', "\"\"");
            db.run(&format!("DELETE FROM \"{name}\""), params![])
                .await?;
            any = true;
        }
    }
    if any {
        // What is deleted stays readable in the file until this.
        db.run("VACUUM", params![]).await?;
    }
    Ok(())
}

/// Wait until the copy answers, and see that it lets nobody in without logging in.
async fn is_closed(child: &mut Child, port: u16) -> Result<(), String> {
    for _ in 0..150 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("it stopped at once ({status})"));
        }
        let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
            continue;
        };
        let ask = "GET / HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n";
        let mut answer = vec![0; 4096];
        let read = async {
            stream.write_all(ask.as_bytes()).await?;
            stream.read(&mut answer).await
        };
        let Ok(Ok(size)) = tokio::time::timeout(Duration::from_secs(5), read).await else {
            continue;
        };
        let answer = String::from_utf8_lossy(&answer[..size]).to_ascii_lowercase();
        return match answer.contains("x-hive-test-copy: closed") {
            true => Ok(()),
            false => Err("strangers could see it, or something else uses that port".to_string()),
        };
    }
    Err("it does not answer".to_string())
}

impl Plugin for TestCopy {
    fn info(&self) -> PluginInfo {
        PluginInfo::new(KEY, "Test copy")
            .about("Try something on a copy of the site first. The real one stays as it is.")
            .group("Site")
            .icon("box")
            .screen("Test copy")
            .setting(
                Setting::number("port", "Port")
                    .min(1024.0)
                    .max(65535.0)
                    .default("5001")
                    .required()
                    .help("The copy listens there."),
            )
            .setting(Setting::text("address", "Address of the copy").help(
                "Such as https://test.example.com, if your web server sends that to this port. \
                 Empty: this server with the port behind it.",
            ))
            .setting(
                Setting::long("empty", "Tables to leave empty")
                    .default("form_answers\nletter_readers\nshop_orders")
                    .help("One per line: data about people that you don't need for a test."),
            )
    }

    fn needs(&self) -> Vec<Need> {
        vec![
            Need::ReadsPeople,
            Need::Other("Makes a second copy of all data on this server.".to_string()),
            Need::Other("Uses as much memory as the site itself while the copy runs.".to_string()),
        ]
    }

    fn missing(&self) -> Option<String> {
        let postgres = self.databases.iter().any(Db::is_postgres);
        postgres.then(|| "This copies SQLite only, and not Postgres.".to_string())
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let address = settings.get("address").trim();
        let fits =
            address.is_empty() || address.starts_with("https://") || address.starts_with("http://");
        fits.then_some(())
            .ok_or_else(|| Wrong::at("address", "Start with https://."))
    }

    /// In the copy: only for people of the panel.
    async fn on_request(&self, _ctx: &Ctx) -> Result<Option<Response>, HttpError> {
        if !is_test_copy() || admin().who().await.is_some() {
            return Ok(None);
        }
        let to = Redirect::to(format!("{}/", admin().url())).into_response();
        Ok(Some(
            to.header("x-hive-test-copy", "closed")
                .header("x-robots-tag", "noindex"),
        ))
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        Ok(Screen::new().page("page", "Make and open the test copy"))
    }

    async fn on_panel(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        if path != "page" {
            return Err(HttpError::not_found("Not Found"));
        }
        if req.method() != Method::POST {
            return Ok(self.page(ctx, None).await);
        }
        let form = Form::<Vec<(String, String)>>::from_request(req).await?.0;
        let what = form
            .iter()
            .find(|(key, _)| key == "do")
            .map_or("", |(_, what)| what);
        let done = match what {
            _ if is_test_copy() => Err(abort(409, "This is the copy.")),
            _ if !admin().has_full_rights().await => Err(abort(
                403,
                "Only people who may change plugins can do this.",
            )),
            "make" => self.make(ctx).await,
            _ => {
                stop(&mut *self.running.lock().await).await;
                Ok("The copy is stopped.".to_string())
            }
        };
        Ok(self.page(ctx, Some(done.map_err(|why| why.message))).await)
    }
}
