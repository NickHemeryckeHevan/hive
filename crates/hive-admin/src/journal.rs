//! What people did with items, with copies, so it can be undone. The plugin
//! [`Undo`](crate::plugins::Undo) switches this on.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use hive_core::HttpError;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, MutexGuard};

use crate::JsonFile;
use crate::model::{Item, ModelMeta, text_of};
use crate::time;

/// More would make the panel slow and the file large.
const MOST_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Did {
    Added,
    Changed,
    Deleted,
}

/// One thing someone did: with one item, or with several at once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Change {
    pub id: String,
    /// In seconds since 1970.
    pub at: u64,
    pub who: String,
    /// The slug of the model.
    pub model: String,
    pub did: Did,
    pub items: Vec<Copy>,
    /// Who undid it, once nothing is left to undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone: Option<String>,
}

/// An item as it was. Without copies there is nothing to undo: only that it happened is kept.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Copy {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Item>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undone: bool,
}

impl Copy {
    pub fn can_undo(&self) -> bool {
        !self.undone && (self.before.is_some() || self.after.is_some())
    }

    /// The fields that people changed, with what they were and what they became.
    pub fn changed<'a>(
        &'a self,
        meta: &'a ModelMeta,
    ) -> impl Iterator<
        Item = (
            &'a crate::Field,
            &'a serde_json::Value,
            &'a serde_json::Value,
        ),
    > {
        const NONE: &serde_json::Value = &serde_json::Value::Null;
        let both = self.before.as_ref().zip(self.after.as_ref());
        let fields = meta.fields.iter().filter(|f| f.editable(false));
        fields.filter_map(move |field| {
            let (before, after) = both?;
            let old = before.get(&field.key).unwrap_or(NONE);
            let new = after.get(&field.key).unwrap_or(NONE);
            (old != new).then_some((field, old, new))
        })
    }

    /// Whether this text stands somewhere in it, on its own.
    fn is_about(&self, wanted: &str) -> bool {
        let copies = self.before.iter().chain(&self.after);
        let mut texts = copies.flat_map(|item| item.values()).map(text_of);
        has_word(&self.id, wanted)
            || has_word(&self.title, wanted)
            || texts.any(|text| has_word(&text, wanted))
    }
}

/// Whether an email address stands in a text, and not only as the end of a longer one.
fn has_word(text: &str, wanted: &str) -> bool {
    let text = text.to_lowercase();
    let part = |c: char| c.is_alphanumeric() || "@._+-".contains(c);
    text.split(|c| !part(c))
        .any(|word| word.trim_matches(['.', '-']) == wanted)
}

impl Change {
    pub fn can_undo(&self) -> bool {
        self.items.iter().any(Copy::can_undo)
    }
}

/// A line of the file.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Line {
    Undone {
        undid: String,
        items: Vec<usize>,
        who: String,
    },
    Change(Change),
}

/// The changes, the oldest first, each with its size in the file.
type Changes = Vec<(Change, usize)>;

/// A file with a line for each change, that only the app can read.
pub(crate) struct Journal {
    file: PathBuf,
    /// In bytes, all together. Then the oldest changes go first.
    most: usize,
    /// `None` until someone needs it.
    all: Mutex<Option<Changes>>,
    /// Two people undoing the same thing must not do it twice.
    pub undoing: Mutex<()>,
}

impl Journal {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            most: MOST_BYTES,
            all: Mutex::default(),
            undoing: Mutex::default(),
        }
    }

    async fn open(&self) -> Result<Opened<'_>, HttpError> {
        let mut all = self.all.lock().await;
        if all.is_none() {
            let shown = self.file.display();
            let text = match tokio::fs::read(&self.file).await {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(HttpError::internal(format!("can't read {shown}: {e}"))),
            };
            let (changes, broken) = read(&text);
            if broken > 0 {
                tracing::warn!("{shown}: {broken} lines can't be read and are left out");
            }
            *all = Some(changes);
            if broken > 0 {
                let opened = Opened { all };
                self.write_all(opened.changes()).await?;
                return Ok(opened);
            }
        }
        Ok(Opened { all })
    }

    pub async fn add(&self, change: Change) -> Result<(), HttpError> {
        let line = line_of(&Line::Change(change.clone()))?;
        let mut open = self.open().await?;
        let size = line.len();
        let total: usize = open.changes().iter().map(|(_, size)| size).sum();
        self.append(line).await?;
        open.changes_mut().push((change, size));
        if total + size > self.most {
            // Well below it, so this doesn't happen every time.
            let mut left = total + size;
            let too_many = open.changes().iter().take_while(|(_, size)| {
                let goes = left > self.most / 10 * 9;
                left -= size;
                goes
            });
            let too_many = too_many.count();
            open.changes_mut().drain(..too_many);
            self.write_all(open.changes()).await?;
        }
        Ok(())
    }

    pub async fn get(&self, id: &str) -> Result<Option<Change>, HttpError> {
        let open = self.open().await?;
        let found = open.changes().iter().find(|(change, _)| change.id == id);
        Ok(found.map(|(change, _)| change.clone()))
    }

    /// These items of a change are as they were before it.
    pub async fn undid(&self, id: &str, items: Vec<usize>, who: &str) -> Result<(), HttpError> {
        let mut open = self.open().await?;
        let (undid, who) = (id.to_string(), who.to_string());
        let line = Line::Undone { undid, items, who };
        self.append(line_of(&line)?).await?;
        mark(open.changes_mut(), line);
        Ok(())
    }

    /// The last ones first, only those with this text in them.
    pub async fn last(&self, search: &str, most: usize) -> Result<Vec<Change>, HttpError> {
        let search = search.to_lowercase();
        let open = self.open().await?;
        let found = open.changes().iter().rev().map(|(change, _)| change);
        let fits = |change: &&Change| {
            let mut texts = change.items.iter().flat_map(|copy| [&copy.id, &copy.title]);
            [&change.who, &change.model]
                .into_iter()
                .any(|text| text.to_lowercase().contains(&search))
                || texts.any(|text| text.to_lowercase().contains(&search))
        };
        Ok(found.filter(fits).take(most).cloned().collect())
    }

    /// Forget what is older than this, and say how many that were.
    pub async fn forget(&self, days: u64) -> Result<usize, HttpError> {
        let since = time::now().saturating_sub(days * 86_400);
        self.keep(|change| change.at >= since).await
    }

    /// What is kept about someone, by email address: when, and the title.
    pub async fn about(&self, email: &str) -> Result<Vec<Change>, HttpError> {
        let email = email.to_lowercase();
        let open = self.open().await?;
        let all = open.changes().iter().map(|(change, _)| change);
        let found = all.filter(|c| c.items.iter().any(|copy| copy.is_about(&email)));
        Ok(found.cloned().collect())
    }

    pub async fn forget_person(&self, email: &str) -> Result<usize, HttpError> {
        let email = email.to_lowercase();
        self.keep(|change| !change.items.iter().any(|copy| copy.is_about(&email)))
            .await
    }

    async fn keep(&self, fits: impl Fn(&Change) -> bool) -> Result<usize, HttpError> {
        let mut open = self.open().await?;
        let kept: Changes = (open.changes().iter())
            .filter(|(change, _)| fits(change))
            .cloned()
            .collect();
        let gone = open.changes().len() - kept.len();
        if gone > 0 {
            self.write_all(&kept).await?;
            *open.changes_mut() = kept;
        }
        Ok(gone)
    }

    async fn append(&self, line: Vec<u8>) -> Result<(), HttpError> {
        self.write(move |path| append(path, &line)).await
    }

    async fn write_all(&self, changes: &Changes) -> Result<(), HttpError> {
        let mut text = Vec::new();
        for (change, _) in changes {
            text.extend(line_of(&Line::Change(change.clone()))?);
        }
        self.write(move |path| JsonFile::write(path, &text)).await
    }

    async fn write(
        &self,
        work: impl FnOnce(&Path) -> std::io::Result<()> + Send + 'static,
    ) -> Result<(), HttpError> {
        let (path, shown) = (self.file.clone(), self.file.display());
        tokio::task::spawn_blocking(move || work(&path))
            .await?
            .map_err(|e| HttpError::internal(format!("can't write {shown}: {e}")))
    }
}

/// The changes, for as long as nobody else may touch them.
struct Opened<'a> {
    all: MutexGuard<'a, Option<Changes>>,
}

impl Opened<'_> {
    fn changes(&self) -> &Changes {
        const NOTHING: &Changes = &Vec::new();
        self.all.as_ref().unwrap_or(NOTHING)
    }

    fn changes_mut(&mut self) -> &mut Changes {
        self.all.get_or_insert_default()
    }
}

fn line_of(line: &Line) -> Result<Vec<u8>, HttpError> {
    let mut text = serde_json::to_vec(line)?;
    text.push(b'\n');
    Ok(text)
}

fn append(path: &Path, line: &[u8]) -> std::io::Result<()> {
    if !path.exists() {
        return JsonFile::write(path, line);
    }
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    file.write_all(line)?;
    file.sync_data()
}

/// The changes in a file, and how many lines make no sense, such as half a line after a crash.
fn read(text: &[u8]) -> (Changes, usize) {
    let (mut changes, mut broken) = (Changes::new(), 0);
    for line in text.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        match serde_json::from_slice(line) {
            Ok(Line::Change(change)) => changes.push((change, line.len() + 1)),
            Ok(undone) => mark(&mut changes, undone),
            Err(_) => broken += 1,
        }
    }
    (changes, broken)
}

fn mark(changes: &mut Changes, line: Line) {
    let Line::Undone { undid, items, who } = line else {
        return;
    };
    // Mostly one of the last.
    let mut found = changes.iter_mut().rev().map(|(change, _)| change);
    let Some(change) = found.find(|change| change.id == undid) else {
        return;
    };
    for at in items {
        if let Some(copy) = change.items.get_mut(at) {
            copy.undone = true;
        }
    }
    if !change.can_undo() {
        change.undone = Some(who);
    }
}

/// What a person can read about one item, for "Find a person".
pub(crate) fn as_found(change: &Change) -> serde_json::Value {
    let mut lines = BTreeMap::from([
        ("when", time::show(change.at)),
        ("what", format!("{:?} in {}", change.did, change.model)),
    ]);
    let titles: Vec<&str> = change.items.iter().map(|c| c.title.as_str()).collect();
    lines.insert("items", titles.join(", "));
    let copies = change
        .items
        .iter()
        .map(|c| c.after.as_ref().or(c.before.as_ref()));
    serde_json::json!({ "about": lines, "copies": copies.collect::<Vec<_>>() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn change(id: &str, at: u64, email: &str) -> Change {
        let item = json!({ "id": 1, "email": email }).as_object().cloned();
        Change {
            id: id.into(),
            at,
            who: "admin".into(),
            model: "customers".into(),
            did: Did::Deleted,
            items: vec![
                Copy {
                    id: "1".into(),
                    title: "Ada".into(),
                    before: item,
                    after: None,
                    undone: false,
                };
                2
            ],
            undone: None,
        }
    }

    fn file() -> PathBuf {
        let name = format!("hive-journal-{}", uuid::Uuid::new_v4());
        std::env::temp_dir().join(name).join("history.json")
    }

    #[tokio::test]
    async fn it_survives_a_restart() {
        let path = file();
        let journal = Journal::new(path.clone());
        journal.add(change("a", 1, "ada@a.example")).await.unwrap();
        journal
            .add(change("b", time::now(), "jon@a.example"))
            .await
            .unwrap();
        journal.undid("b", vec![1], "lena").await.unwrap();
        assert!(
            journal.get("b").await.unwrap().unwrap().can_undo(),
            "one of two is left"
        );
        journal.undid("b", vec![0], "lena").await.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // A crash in the middle of a line.
        let mut text = std::fs::read(&path).unwrap();
        text.extend(b"{\"id\":\"c\",\"at\"");
        std::fs::write(&path, text).unwrap();
        let journal = Journal::new(path.clone());
        let last = journal.last("", 10).await.unwrap();
        let ids: Vec<&str> = last.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
        assert_eq!(last[0].undone.as_deref(), Some("lena"));
        journal.add(change("d", 1, "x")).await.unwrap();
        let again = Journal::new(path.clone());
        assert_eq!(
            again.last("", 10).await.unwrap().len(),
            3,
            "the next line is whole"
        );

        assert_eq!(again.forget(30).await.unwrap(), 2);
        assert_eq!(
            Journal::new(path.clone()).last("", 10).await.unwrap().len(),
            1
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_person_is_found_and_forgotten() {
        let path = file();
        let journal = Journal::new(path.clone());
        journal.add(change("a", 1, "Ada@a.example")).await.unwrap();
        journal
            .add(change("b", 1, "not-ada@a.example"))
            .await
            .unwrap();
        assert_eq!(journal.about("ada@a.example").await.unwrap().len(), 1);
        assert_eq!(journal.forget_person("ada@A.example").await.unwrap(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("Ada@a.example") && text.contains("not-ada@a.example"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn the_oldest_make_room() {
        let path = file();
        let mut journal = Journal::new(path.clone());
        journal.most = 16 * 1024;
        let long = "x".repeat(1024);
        for at in 0..12 {
            journal
                .add(change(&at.to_string(), at, &long))
                .await
                .unwrap();
        }
        let size = std::fs::metadata(&path).unwrap().len() as usize;
        assert!(size <= 16 * 1024, "{size}");
        let last = journal.last("", 100).await.unwrap();
        assert_eq!(last[0].id, "11");
        assert!(last.len() < 9 && last.len() > 4, "{}", last.len());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
