//! Bringing the tables up to date.

use std::path::Path;

use crate::{DbError, Result};

/// The `.sql` files of a folder, built into the program by `migrations!("migrations")`.
///
/// Name them so that they sort in the right order: `001-start.sql`, `002-add-owner.sql`. A file
/// that has run never runs again, and may not change any more: make a new one.
#[derive(Debug, Clone, Copy)]
pub struct Migrations {
    #[doc(hidden)]
    pub files: &'static [(&'static str, &'static str)],
    #[doc(hidden)]
    pub folder: &'static str,
}

#[derive(Debug, Clone)]
pub(crate) struct File {
    pub name: String,
    pub sql: String,
    /// To notice changes to a file that already ran.
    #[allow(dead_code)] // without a database feature
    pub sum: String,
}

impl File {
    fn new(name: &str, sql: &str) -> Self {
        // FNV-1a, on the text without Windows line ends: git may add those.
        let sum = sql
            .bytes()
            .filter(|b| *b != b'\r')
            .fold(0xcbf29ce484222325u64, |sum, byte| {
                (sum ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });
        Self {
            name: name.to_string(),
            sql: sql.to_string(),
            sum: format!("{sum:016x}"),
        }
    }
}

impl Migrations {
    /// The files built in. Cargo doesn't notice a *new* file in a folder, so where the source is at
    /// hand that is checked: a forgotten table would only show up much later.
    pub(crate) fn files(&self) -> Result<Vec<File>> {
        let built: Vec<File> = self
            .files
            .iter()
            .map(|(n, sql)| File::new(n, sql))
            .collect();
        let Ok(entries) = std::fs::read_dir(self.folder) else {
            return Ok(built);
        };
        let mut now = Vec::new();
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.extension().is_some_and(|ext| ext == "sql")
                && let Some(name) = path.file_stem().and_then(|n| n.to_str())
            {
                let sql = std::fs::read_to_string(&path)
                    .map_err(|e| DbError::Migration(format!("{}: {e}", path.display())))?;
                now.push(File::new(name, &sql));
            }
        }
        now.sort_by(|a, b| a.name.cmp(&b.name));
        let new = now.iter().find(|f| !built.iter().any(|b| b.name == f.name));
        match new {
            // While developing, simply use what is in the folder.
            Some(_) if cfg!(debug_assertions) => Ok(now),
            Some(file) => Err(DbError::Migration(format!(
                "{}/{}.sql is new, but not in this program yet: run `cargo clean -p` for your app \
                 and build it again",
                Path::new(self.folder).display(),
                file.name
            ))),
            None => Ok(built),
        }
    }
}

/// Which files still have to run, given the ones that did.
#[allow(dead_code)] // without a database feature
pub(crate) fn to_run(files: Vec<File>, done: &[(String, String)]) -> Result<Vec<File>> {
    let mut todo = Vec::new();
    for file in files {
        match done.iter().find(|(name, _)| *name == file.name) {
            Some((_, sum)) if *sum != file.sum => {
                return Err(DbError::Migration(format!(
                    "{}.sql was changed after it ran; undo that and put the change in a new file",
                    file.name
                )));
            }
            Some(_) => {}
            None => todo.push(file),
        }
    }
    Ok(todo)
}

#[allow(dead_code)] // without a database feature
pub(crate) const TABLE: &str = "CREATE TABLE IF NOT EXISTS hive_migrations \
     (name TEXT PRIMARY KEY, sum TEXT NOT NULL, at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP)";
