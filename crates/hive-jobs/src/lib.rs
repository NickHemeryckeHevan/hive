//! Work outside a request that must happen, now or at a fixed time.
//!
//! ```ignore
//! App::new().with(Db::from_env()).with(Jobs::new())
//!
//! #[job]
//! async fn welcome(email: String) -> Reply<()> { … }
//!
//! #[every("5m")]
//! async fn refresh_prices() -> Reply<()> { … }
//!
//! welcome::queue(user.email).await?; // from a handler
//! ```
//!
//! Jobs wait in the database, so they survive a restart and several servers share the work.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hive_core::auto::JobsEnabled;
use hive_core::{App, AutoJob, CompiledApp, Component, HttpError, JobTime, Reply, try_app};
use hive_db::{Db, DbError, Tx, params};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

/// A job that runs says every so often that it still does. If that stops for this long, its
/// server is gone and another one takes over.
const LEASE: Duration = Duration::from_secs(60);

/// Runs the functions marked `#[job]`, `#[every("5m")]` and `#[daily("03:00")]`.
#[derive(Debug, Clone)]
pub struct Jobs {
    workers: usize,
    keep_failed: Duration,
}

impl Default for Jobs {
    fn default() -> Self {
        Self::new()
    }
}

impl Jobs {
    pub fn new() -> Self {
        Self {
            workers: 4,
            keep_failed: Duration::from_secs(30 * 86400),
        }
    }

    /// How many jobs this server does at once (4). With 0 it only adds jobs, for others to do.
    pub fn workers(mut self, workers: usize) -> Self {
        self.workers = workers;
        self
    }

    /// How long jobs that failed for good stay in the table `hive_jobs` (30 days).
    pub fn keep_failed(mut self, time: Duration) -> Self {
        self.keep_failed = time;
        self
    }
}

/// Wakes the workers of this server, so a new job doesn't wait for the next look.
struct Wake(Notify);

impl Component for Jobs {
    fn register(self, app: App) -> App {
        let mut seen = HashMap::new();
        for job in hive_core::auto::jobs() {
            if seen.insert(job.name, ()).is_some() {
                let text = "two jobs are both named `{}`; give one another name";
                return app.fail(text.replace("{}", job.name) + " with `name = \"…\"`");
            }
        }
        app.state(JobsEnabled)
            .state(Wake(Notify::new()))
            .on_start(|app| async move { make_tables(&app).await })
            .on_serve(move |app| {
                let settings = self.clone();
                async move {
                    if settings.workers == 0 {
                        return;
                    }
                    if app.state::<Db>().is_some() {
                        let work = Arc::new(tokio::sync::Semaphore::new(settings.workers));
                        app.background(take_jobs(app.clone(), work));
                        app.background(clean_up(app.clone(), settings.keep_failed));
                    }
                    for job in hive_core::auto::jobs().filter(|j| j.when != JobTime::Queued) {
                        app.background(keep_time(app.clone(), job));
                    }
                }
            })
    }
}

// Times are numbers (milliseconds since 1970), as those are the same in every database.
async fn make_tables(app: &CompiledApp) -> Result<(), HttpError> {
    let Some(db) = app.state::<Db>() else {
        if let Some(job) = hive_core::auto::jobs().find(|j| j.when == JobTime::Queued) {
            return Err(HttpError::internal(format!(
                "`{}` is a #[job], and those wait in the database: add `.with(Db::from_env())`",
                job.name
            )));
        }
        return Ok(());
    };
    for sql in [
        "CREATE TABLE IF NOT EXISTS hive_jobs (id TEXT PRIMARY KEY, name TEXT NOT NULL, \
         args TEXT NOT NULL, run_at BIGINT NOT NULL, tries INTEGER NOT NULL DEFAULT 0, \
         max_tries INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'waiting', error TEXT)",
        "CREATE INDEX IF NOT EXISTS hive_jobs_next ON hive_jobs (state, run_at)",
        "CREATE TABLE IF NOT EXISTS hive_schedule (name TEXT PRIMARY KEY, next_at BIGINT NOT NULL)",
    ] {
        // Two servers that start together can both try to make it; then it is there after all.
        if let Err(first) = db.run(sql, params![]).await {
            tokio::time::sleep(Duration::from_millis(200)).await;
            db.run(sql, params![]).await.map_err(|_| first)?;
        }
    }
    Ok(())
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

fn millis(time: Duration) -> i64 {
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX / 4)
}

// ---------------------------------------------------------------------------------------------
// The queue

const ADD: &str =
    "INSERT INTO hive_jobs (id, name, args, run_at, max_tries) VALUES ($1, $2, $3, $4, $5)";

/// What `welcome::queue(...)` calls.
#[doc(hidden)]
pub async fn add(name: &str, tries: u32, delay: Duration, args: &impl Serialize) -> Reply<()> {
    let app = try_app().ok_or_else(|| {
        HttpError::internal("a job can only be added in a request or background work")
    })?;
    let (Some(db), Some(wake)) = (app.state::<Db>(), app.state::<Wake>()) else {
        return Err(HttpError::internal(format!(
            "to add the job `{name}` the app needs `.with(Db::from_env()).with(Jobs::new())`"
        )));
    };
    let (id, args) = (uuid::Uuid::new_v4(), serde_json::to_string(args)?);
    let at = now().saturating_add(millis(delay));
    db.run(ADD, params![id, name, args, at, tries]).await?;
    wake.0.notify_one();
    Ok(())
}

/// What `welcome::queue_in(&tx, ...)` calls. The workers can only see it after the commit, so
/// there is no use in waking them now.
#[doc(hidden)]
pub async fn add_in(tx: &Tx, name: &str, tries: u32, args: &impl Serialize) -> Reply<()> {
    let (id, args) = (uuid::Uuid::new_v4(), serde_json::to_string(args)?);
    tx.run(ADD, params![id, name, args, now(), tries]).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
struct Taken {
    id: String,
    name: String,
    args: String,
    tries: u32,
    max_tries: u32,
}

/// Take the job that has waited longest, or one whose server stopped answering. `run_at` of a
/// job that runs is the moment its server is thought to be gone.
async fn next(db: &Db) -> Result<Option<Taken>, DbError> {
    // Two servers never get the same one: Postgres skips rows that someone else is taking, and
    // SQLite lets one write at a time.
    let skip = if db.is_postgres() {
        "FOR UPDATE SKIP LOCKED"
    } else {
        ""
    };
    let sql = format!(
        "UPDATE hive_jobs SET state = 'running', tries = tries + 1, run_at = $2 WHERE id = \
         (SELECT id FROM hive_jobs WHERE state IN ('waiting', 'running') AND run_at <= $1 \
         ORDER BY run_at LIMIT 1 {skip}) RETURNING id, name, args, tries, max_tries"
    );
    let start = now();
    db.one(&sql, params![start, start + millis(LEASE)]).await
}

async fn take_jobs(app: CompiledApp, turns: Arc<tokio::sync::Semaphore>) {
    let (Some(db), Some(wake)) = (app.state::<Db>(), app.state::<Wake>()) else {
        return;
    };
    let mut quiet = Duration::from_secs(1);
    loop {
        // First a free worker, then a job: one that is taken has to start right away.
        let turn = tokio::select! {
            _ = app.stopping() => return,
            turn = Arc::clone(&turns).acquire_owned() => match turn {
                Ok(turn) => turn,
                Err(_) => return,
            },
        };
        match next(&db).await {
            Ok(Some(job)) => {
                quiet = Duration::from_secs(1);
                let (app, db) = (app.clone(), Db::clone(&db));
                app.clone().background(async move {
                    do_job(&app, &db, job).await;
                    drop(turn);
                });
            }
            found => {
                drop(turn);
                if let Err(err) = found {
                    tracing::error!("can't look for jobs: {err}");
                    quiet = (quiet * 2).min(Duration::from_secs(30));
                }
                tokio::select! {
                    _ = app.stopping() => return,
                    _ = wake.0.notified() => {}
                    _ = tokio::time::sleep(quiet) => {}
                }
            }
        }
    }
}

async fn do_job(app: &CompiledApp, db: &Db, job: Taken) {
    let Some(known) = hive_core::auto::jobs().find(|j| j.name == job.name) else {
        // Perhaps from a newer version that runs next to this one.
        tracing::warn!(
            "there is no job `{}` in this version; leaving it for another",
            job.name
        );
        let again = now() + millis(Duration::from_secs(300));
        let sql =
            "UPDATE hive_jobs SET state = 'waiting', tries = tries - 1, run_at = $2 WHERE id = $1";
        report(db.run(sql, params![&job.id, again]).await);
        return;
    };
    // It was taken over so often because its server died each time; perhaps the job does that.
    let result = if job.tries > job.max_tries {
        Err(HttpError::internal(
            "every server that tried it stopped halfway",
        ))
    } else {
        run_and_say_so(app, db, &job, known).await
    };

    // Only if it is still ours: after a long pause another server may have it.
    let mine = "WHERE id = $1 AND state = 'running' AND tries = $2";
    let Err(err) = result else {
        let sql = format!("DELETE FROM hive_jobs {mine}");
        report(db.run(&sql, params![&job.id, job.tries]).await);
        return;
    };
    let error: String = err.to_string().chars().take(2000).collect();
    if job.tries >= job.max_tries {
        tracing::error!(
            "job `{}` failed for good, after {} tries: {err}",
            job.name,
            job.tries
        );
        let sql = format!("UPDATE hive_jobs SET state = 'failed', run_at = $3, error = $4 {mine}");
        report(
            db.run(&sql, params![&job.id, job.tries, now(), error])
                .await,
        );
    } else {
        let wait = pause(job.tries);
        tracing::warn!("job `{}` failed, again in {wait:?}: {err}", job.name);
        let sql = format!("UPDATE hive_jobs SET state = 'waiting', run_at = $3, error = $4 {mine}");
        let at = now() + millis(wait);
        report(db.run(&sql, params![&job.id, job.tries, at, error]).await);
    }
}

/// 10 seconds, 1 minute, 6 minutes, 36 minutes, …, at most a day.
fn pause(tries: u32) -> Duration {
    let secs = 10u64.saturating_mul(6u64.saturating_pow(tries.saturating_sub(1)));
    Duration::from_secs(secs.min(86400))
}

async fn run_and_say_so(
    app: &CompiledApp,
    db: &Db,
    job: &Taken,
    known: &AutoJob,
) -> Result<(), HttpError> {
    let still_here = async {
        loop {
            tokio::time::sleep(LEASE / 3).await;
            let sql = "UPDATE hive_jobs SET run_at = $3 WHERE id = $1 AND state = 'running' AND tries = $2";
            report(
                db.run(sql, params![&job.id, job.tries, now() + millis(LEASE)])
                    .await,
            );
        }
    };
    let args = serde_json::from_str(&job.args)?;
    tokio::select! {
        result = app.attempt((known.run)(args)) => result,
        _ = still_here => Ok(()),
    }
}

fn report(result: Result<u64, DbError>) {
    if let Err(err) = result {
        tracing::error!("can't write down how a job went: {err}");
    }
}

async fn clean_up(app: CompiledApp, keep: Duration) {
    let Some(db) = app.state::<Db>() else { return };
    loop {
        let sql = "DELETE FROM hive_jobs WHERE state = 'failed' AND run_at < $1";
        report(db.run(sql, params![now() - millis(keep)]).await);
        tokio::select! {
            _ = app.stopping() => return,
            _ = tokio::time::sleep(Duration::from_secs(3600)) => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The clock

const DAY: i64 = 86_400_000;

/// The first moment after `from` that this job should run. Counted from midnight 1970 and not
/// from when the server started, so all servers agree.
fn moment(when: JobTime, from: i64) -> i64 {
    match when {
        JobTime::Every(secs) => {
            let step = (secs as i64).saturating_mul(1000).max(1);
            (from / step + 1) * step
        }
        JobTime::Daily(secs) => {
            let today = from / DAY * DAY + secs as i64 * 1000;
            if today > from { today } else { today + DAY }
        }
        JobTime::Queued => i64::MAX,
    }
}

async fn keep_time(app: CompiledApp, job: &'static AutoJob) {
    let db = app.state::<Db>();
    let mut at = moment(job.when, now());
    loop {
        // Not too long at once: the clock of the computer may be set or it may have slept.
        let wait = (at - now()).clamp(0, 60_000) as u64;
        tokio::select! {
            _ = app.stopping() => return,
            _ = tokio::time::sleep(Duration::from_millis(wait)) => {}
        }
        if now() < at {
            continue;
        }
        let mine = match &db {
            Some(db) => first_to_claim(db, job.name, at).await,
            None => Ok(true),
        };
        match mine {
            Ok(true) => {
                if let Err(err) = app.attempt((job.run)(serde_json::Value::Null)).await {
                    tracing::error!("`{}` failed: {err}", job.name);
                }
            }
            Ok(false) => {}
            Err(err) => tracing::error!("can't see whose turn `{}` is: {err}", job.name),
        }
        // Times that passed while it ran are skipped, not caught up.
        at = moment(job.when, now());
    }
}

/// Every server tries to write down the same moment; only the first one changes the row.
async fn first_to_claim(db: &Db, name: &str, at: i64) -> Result<bool, DbError> {
    let sql = "INSERT INTO hive_schedule (name, next_at) VALUES ($1, $2) ON CONFLICT (name) \
               DO UPDATE SET next_at = excluded.next_at WHERE hive_schedule.next_at < excluded.next_at";
    Ok(db.run(sql, params![name, at]).await? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moments() {
        let noon = 12 * 3_600_000 + 500;
        assert_eq!(moment(JobTime::Every(300), noon), 12 * 3_600_000 + 300_000);
        assert_eq!(moment(JobTime::Daily(3 * 3600), noon), DAY + 3 * 3_600_000);
        assert_eq!(moment(JobTime::Daily(13 * 3600), noon), 13 * 3_600_000);
        let exactly = 13 * 3_600_000;
        assert_eq!(moment(JobTime::Daily(13 * 3600), exactly), DAY + exactly);
    }

    #[test]
    fn pauses_grow() {
        let secs: Vec<u64> = (1..=4).map(|n| pause(n).as_secs()).collect();
        assert_eq!(secs, [10, 60, 360, 2160]);
        assert_eq!(pause(40).as_secs(), 86400);
    }
}
