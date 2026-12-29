//! A copy of everything, locked with a password, every day or week.

mod storage;

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, NaiveDateTime, Utc};
use hive_admin::{Ctx, Health, Job, Need, Plugin, PluginInfo, Screen, Setting, Settings, Wrong};
use hive_core::{HttpError, abort};
use hive_db::{Db, params};
use serde::Deserialize;

pub use storage::Call;

use crate::lock::{Contents, check};
use storage::{Storage, Web};

const DAY: &str = "Every day";
const WEEK: &str = "Every week";
const START: &str = "backup-";
const END: &str = ".hive";
/// It is sent in one piece, from memory.
const MOST_SENT: u64 = 1 << 30;

pub(crate) fn now() -> DateTime<Utc> {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let seconds = since.map_or(0, |d| d.as_secs() as i64);
    DateTime::from_timestamp(seconds, 0).unwrap_or_default()
}

/// Copies databases and folders to one file, locked with a password, and keeps the last ones here
/// and at a storage service (S3).
///
/// ```ignore
/// Admin::new().plugin(
///     Backup::new("data/backups") // where they are kept; in Docker on a volume
///         .database(db.clone())
///         .files("data/uploads")
///         .files("data/admin-plugins.json"),
/// )
/// ```
///
/// Databases are copied by SQLite itself, so a copy is whole, also while people work in it. For
/// Postgres, use what your host offers, or `pg_dump`.
pub struct Backup {
    folder: PathBuf,
    databases: Vec<Db>,
    parts: Vec<PathBuf>,
    web: Web,
    /// Two at the same time would be in each other's way.
    busy: tokio::sync::Mutex<()>,
    /// Why the last one did not work, if so.
    failed: Mutex<Option<String>>,
}

#[derive(Deserialize)]
struct File {
    name: String,
    file: Option<String>,
}

/// The name a part gets in the backup: its path, without what leads out of the folder.
fn name_in(path: &Path) -> PathBuf {
    let parts = path.components();
    let parts = parts.filter(|part| matches!(part, Component::Normal(_)));
    Path::new("files").join(parts.collect::<PathBuf>())
}

/// When a backup with this name was made.
fn made_at(name: &str) -> Option<DateTime<Utc>> {
    let day = name.strip_prefix(START)?.strip_suffix(END)?;
    let at = NaiveDateTime::parse_from_str(day, "%Y-%m-%d-%H%M%S").ok()?;
    Some(at.and_utc())
}

/// The backups in this folder and their sizes, oldest first.
fn kept(folder: &Path) -> io::Result<Vec<(String, u64)>> {
    let all = match std::fs::read_dir(folder) {
        Ok(all) => all,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in all {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if made_at(&name).is_some() {
            found.push((name, entry.metadata()?.len()));
        }
    }
    found.sort();
    Ok(found)
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} kB", bytes.div_ceil(1000)),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// The oldest ones, above the number to keep.
fn too_many(all: &[(String, u64)], keep: usize) -> impl Iterator<Item = &String> {
    let old = all.len().saturating_sub(keep);
    all[..old].iter().map(|(name, _)| name)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, HttpError> {
    let done = tokio::task::spawn_blocking(work).await;
    let done = done.map_err(|e| HttpError::internal(format!("the backup broke off: {e}")))?;
    done.map_err(|e| abort(500, format!("The backup failed: {e}.")))
}

impl Backup {
    /// The folder the backups are kept in.
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            databases: Vec::new(),
            parts: Vec::new(),
            web: Web::default(),
            busy: tokio::sync::Mutex::new(()),
            failed: Mutex::default(),
        }
    }

    /// Copy this database. Only SQLite.
    pub fn database(mut self, db: Db) -> Self {
        self.databases.push(db);
        self
    }

    /// Copy a file, or a folder with everything in it.
    pub fn files(mut self, path: impl Into<PathBuf>) -> Self {
        self.parts.push(path.into());
        self
    }

    /// Send requests to the storage service in another way, such as a pretend one in tests.
    pub fn web<F, Fut>(mut self, send: F) -> Self
    where
        F: Fn(Call) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(u16, String), String>> + Send + 'static,
    {
        self.web = Web::with(send);
        self
    }

    /// Make one now, and say how it went.
    async fn make(&self, settings: &Settings) -> Result<String, HttpError> {
        let _busy = self
            .busy
            .try_lock()
            .map_err(|_| abort(409, "A backup is being made at this moment."))?;
        let done = self.make_and_send(settings).await;
        let why = done.as_ref().err().map(|e| e.message.clone());
        *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = why;
        done
    }

    async fn make_and_send(&self, settings: &Settings) -> Result<String, HttpError> {
        let name = format!("{START}{}{END}", now().format("%Y-%m-%d-%H%M%S"));
        let work = self.folder.join("work");
        blocking({
            let work = work.clone();
            move || {
                // What a server that stopped halfway left behind.
                if work.exists() {
                    std::fs::remove_dir_all(&work)?;
                }
                let mut folder = std::fs::DirBuilder::new();
                folder.recursive(true);
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
                folder.create(&work)
            }
        })
        .await?;
        let made = self.pack(&work, &name, settings).await;
        let _ = tokio::fs::remove_dir_all(&work).await;
        let files = made?;

        let keep = settings.number("keep").unwrap_or(14.0).max(1.0) as usize;
        let (folder, own) = (self.folder.clone(), name.clone());
        let bytes = blocking(move || {
            let all = kept(&folder)?;
            for old in too_many(&all, keep) {
                std::fs::remove_file(folder.join(old))?;
            }
            Ok(std::fs::metadata(folder.join(own))?.len())
        })
        .await?;
        let said = format!("{name}: {files} files, {}", size(bytes));
        let Some(storage) = Storage::of(settings, &self.web) else {
            return Ok(format!("{said}, only kept on this server"));
        };
        let sent = async {
            if bytes > MOST_SENT {
                return Err("it is larger than 1 GB".to_string());
            }
            let file = tokio::fs::read(self.folder.join(&name)).await;
            let file = file.map_err(|e| e.to_string())?;
            storage.put(&name, file.into()).await?;
            let all = storage.list(START).await?;
            let ours: Vec<_> = all
                .into_iter()
                .filter(|(n, _)| made_at(n).is_some())
                .collect();
            for old in too_many(&ours, keep) {
                storage.remove(old).await?;
            }
            Ok(())
        };
        match sent.await {
            Ok(()) => Ok(format!("{said}, also sent to your storage")),
            Err(why) => {
                let text = format!("The backup is on this server, but was not sent: {why}.");
                Err(abort(502, text))
            }
        }
    }

    /// Make the file and read it again, before it gets its name.
    async fn pack(&self, work: &Path, name: &str, settings: &Settings) -> Result<usize, HttpError> {
        let mut parts = Vec::new();
        let mut skip = vec![self.folder.clone()];
        for (at, db) in self.databases.iter().enumerate() {
            let files: Vec<File> = db.all("PRAGMA database_list", params![]).await?;
            let file = files.into_iter().find(|file| file.name == "main");
            let file = file
                .and_then(|file| file.file)
                .filter(|file| !file.is_empty());
            let own = file.as_deref().map(Path::new);
            let own = own
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy());
            let mut own = own.map_or("app.db".to_string(), |name| name.into_owned());
            if parts
                .iter()
                .any(|(_, other)| *other == Path::new("databases").join(&own))
            {
                own = format!("{}-{own}", at + 1);
            }
            let copy = work.join(format!("{at}.db"));
            let to = copy.to_string_lossy().into_owned();
            db.run("VACUUM INTO $1", params![to]).await?;
            parts.push((copy, Path::new("databases").join(own)));
            if let Some(file) = file {
                skip.extend(["", "-wal", "-shm"].map(|end| format!("{file}{end}").into()));
            }
        }
        parts.extend(self.parts.iter().map(|path| (path.clone(), name_in(path))));
        let (new, done) = (work.join("new"), self.folder.join(name));
        let password = settings.get("password").to_string();
        blocking(move || {
            let skip = skip.iter().filter_map(|path| path.canonicalize().ok());
            let contents = Contents {
                parts,
                skip: skip.collect(),
            };
            let files = contents.pack(&new, &password)?;
            if check(&new, &password)? != files {
                return Err(io::Error::other("it can't be read back"));
            }
            std::fs::rename(&new, &done)?;
            Ok(files)
        })
        .await
    }

    async fn last(&self) -> Result<Vec<(String, u64)>, HttpError> {
        let folder = self.folder.clone();
        blocking(move || kept(&folder)).await
    }
}

impl Plugin for Backup {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("backup", "Backups")
            .about("Copies everything, locked with your password.")
            .group("Site")
            .icon("shield")
            .screen("Backups")
            .try_out()
            .setting(
                Setting::secret("password", "Password for the backups")
                    .required()
                    .help(
                        "At least 12 letters. Also keep it somewhere else: without it nobody can \
                         open a backup, and older ones keep the password they were made with.",
                    ),
            )
            .setting(Setting::choice("when", "When", [DAY, WEEK]))
            .setting(
                Setting::number("keep", "How many to keep")
                    .min(1.0)
                    .max(365.0)
                    .default("14"),
            )
            .setting(Setting::text("s3-address", "Address of your storage").help(
                "To keep them somewhere else as well, at a service that works with S3. Such as \
                 https://s3.eu-west-1.amazonaws.com. Empty: only on this server.",
            ))
            .setting(Setting::text("s3-region", "Region").help("Such as eu-west-1."))
            .setting(Setting::text("s3-bucket", "Bucket"))
            .setting(Setting::text("s3-id", "Access key"))
            .setting(Setting::secret("s3-secret", "Secret key"))
    }

    fn needs(&self) -> Vec<Need> {
        vec![
            Need::ReadsPeople,
            Need::Other("Sends the locked backups to your storage, if you fill it in.".into()),
        ]
    }

    fn missing(&self) -> Option<String> {
        if self.databases.iter().any(Db::is_postgres) {
            let text = "This copies SQLite only. For Postgres, use the backups of your host.";
            return Some(text.to_string());
        }
        let empty = self.databases.is_empty() && self.parts.is_empty();
        empty.then(|| "The app doesn't say yet what to copy.".to_string())
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let password = settings.get("password");
        if !password.is_empty() && password.chars().count() < 12 {
            return Err(Wrong::at("password", "Use at least 12 letters."));
        }
        let address = settings.get("s3-address").trim();
        if address.is_empty() {
            return Ok(());
        }
        let host = address.strip_prefix("https://").unwrap_or_default();
        let host = host.trim_end_matches('/');
        let fits = |c: char| c.is_ascii_alphanumeric() || ".-:".contains(c);
        if host.is_empty() || !host.chars().all(fits) {
            let text = "Only https:// and the name of the service, without the bucket.";
            return Err(Wrong::at("s3-address", text));
        }
        for key in ["s3-region", "s3-bucket", "s3-id", "s3-secret"] {
            if settings.get(key).trim().is_empty() {
                return Err(Wrong::at(key, "Needed to use your storage."));
            }
        }
        Ok(())
    }

    /// Makes a real one.
    async fn try_out(&self, ctx: &Ctx) -> Result<String, HttpError> {
        self.make(ctx).await
    }

    fn jobs(&self) -> Vec<Job> {
        let every = Duration::from_secs(60 * 60);
        vec![
            Job::every(every, "make", "Make a backup if it is time")
                .limit(Duration::from_secs(3600)),
        ]
    }

    async fn run_job(&self, ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        let last = self.last().await?;
        let last = last.last().and_then(|(name, _)| made_at(name));
        // A little less, or it would be an hour later every time.
        let wait = if ctx.get("when") == WEEK { 7 * 24 } else { 24 } * 60 - 10;
        let failed = self
            .failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        match last {
            Some(last) if !failed && (now() - last).num_minutes() < wait => Ok(format!(
                "Not yet: the last one is from {} UTC",
                last.format("%Y-%m-%d %H:%M")
            )),
            _ => self.make(ctx).await,
        }
    }

    fn health(&self, _settings: &Settings) -> Health {
        let failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        failed.clone().map_or(Health::Ok, Health::Warning)
    }

    async fn screen(&self, ctx: &Ctx) -> Result<Screen, HttpError> {
        let mut screen = Screen::new();
        if ctx.get("s3-address").trim().is_empty() {
            screen = screen.text(
                "These backups are only on this server. If its disk breaks, they are gone too: \
                 fill in a storage service.",
            );
        }
        let mut all = self.last().await?;
        all.reverse();
        let rows = all.iter().filter_map(|(name, bytes)| {
            let at = made_at(name)?.format("%Y-%m-%d %H:%M UTC").to_string();
            Some(vec![at, size(*bytes), name.clone()])
        });
        Ok(screen
            .table(
                ["Made", "Size", "File"],
                rows.collect(),
                "There is no backup yet.",
            )
            .text(format!(
                "They are in the folder {}. To open one: hive backup open <file> <new folder>.",
                self.folder.display()
            )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let at = made_at("backup-2026-12-29-031500.hive").unwrap();
        assert_eq!(at.to_rfc3339(), "2026-12-29T03:15:00+00:00");
        assert!(made_at("backup-2026-12-29.hive").is_none());
        assert!(made_at("photo.jpg").is_none());
        assert_eq!(
            name_in(Path::new("../data/./up")),
            Path::new("files/data/up")
        );
        assert_eq!(name_in(Path::new("/srv/up")), Path::new("files/srv/up"));
        let all = ["a", "b", "c"].map(|name| (name.to_string(), 1));
        assert_eq!(too_many(&all, 2).collect::<Vec<_>>(), ["a"]);
        assert_eq!(too_many(&all, 5).count(), 0);
    }
}
