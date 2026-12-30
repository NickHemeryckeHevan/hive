//! Where the plugin store keeps what people chose.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;

use hive_core::{BoxFuture, HttpError};
use serde::{Deserialize, Serialize};

/// Everything there is to keep about plugins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginData {
    /// By key of the plugin.
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginState>,
    /// Who changed what, the last change first. Never with values.
    #[serde(default)]
    pub log: Vec<PluginChange>,
    /// Plugins that people uploaded, and uploads that wait for a yes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uploaded: Vec<UploadedPlugin>,
    /// The accounts of Google and Microsoft that logged in, by way and address: `google ada@…`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub signed_in: BTreeMap<String, SignedIn>,
}

/// The account behind an email address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignedIn {
    /// What never changes about the account.
    pub id: String,
    /// The organization it belongs to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
}

/// A plugin that someone uploaded. The file itself is in the folder for uploads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadedPlugin {
    pub key: String,
    /// The SHA-256 of the file, which is also its name.
    pub file: String,
    /// In bytes.
    pub size: u64,
    /// When it was uploaded, in seconds since 1970, and by whom.
    pub at: u64,
    pub who: String,
    /// `None`: it waits, and does nothing.
    #[serde(default)]
    pub approved: Option<Approval>,
    /// What it says about itself (`plugin.json`).
    pub manifest: serde_json::Value,
}

/// Someone looked at what a plugin asks for, and said yes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub at: u64,
    pub who: String,
}

/// One change, for the list of changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginChange {
    /// Seconds since 1970.
    pub at: u64,
    pub who: String,
    /// The name of the plugin.
    pub plugin: String,
    /// "switched on", or which settings changed.
    pub what: String,
}

/// Settings as they were before a change.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginVersion {
    pub id: String,
    /// When they were replaced, in seconds since 1970, and by whom.
    pub at: u64,
    pub who: String,
    /// May hold secrets, like those of [`PluginState`].
    pub settings: BTreeMap<String, String>,
}

/// Without the settings: there may be a secret in them.
impl fmt::Debug for PluginVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginVersion")
            .field("id", &self.id)
            .field("at", &self.at)
            .field("who", &self.who)
            .finish_non_exhaustive()
    }
}

/// Whether a plugin is on, and its settings.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginState {
    #[serde(default)]
    pub on: bool,
    /// May hold secrets: keep them where only the app can read them.
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// Earlier settings, the last ones first.
    #[serde(default)]
    pub history: Vec<PluginVersion>,
}

/// Only the names of the settings: there may be a secret in it.
impl fmt::Debug for PluginState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginState")
            .field("on", &self.on)
            .field("settings", &self.settings.keys())
            .field("history", &self.history)
            .finish()
    }
}

/// Keeps what people chose in the plugin store. The default is a
/// [`JsonFile`]; write your own to keep it in a database.
pub trait PluginStore: Send + Sync + 'static {
    /// Read once, when the app starts.
    fn load(&self) -> impl Future<Output = Result<PluginData, HttpError>> + Send;

    /// Replace everything.
    fn save(&self, all: &PluginData) -> impl Future<Output = Result<(), HttpError>> + Send;
}

/// A file that only the user of the app can read. It appears when someone saves something.
#[derive(Debug, Clone)]
pub struct JsonFile {
    path: PathBuf,
}

impl JsonFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub(crate) fn write(path: &std::path::Path, text: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(folder) = folder {
            std::fs::create_dir_all(folder)?;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        // Written beside it and then moved over it, so there is never half a file.
        let new = path.with_file_name(format!(".{name}.{}", uuid::Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options.open(&new).and_then(|mut file| {
            file.write_all(text)?;
            file.sync_all()?;
            std::fs::rename(&new, path)
        });
        if written.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        written
    }
}

impl PluginStore for JsonFile {
    async fn load(&self) -> Result<PluginData, HttpError> {
        let shown = self.path.display();
        match tokio::fs::read(&self.path).await {
            // Not the error of serde: it can quote what is in the file.
            Ok(raw) => serde_json::from_slice(&raw).map_err(|e| {
                HttpError::internal(format!(
                    "the plugin settings in {shown} are not valid (line {})",
                    e.line()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PluginData::default()),
            Err(e) => Err(HttpError::internal(format!("can't read {shown}: {e}"))),
        }
    }

    async fn save(&self, all: &PluginData) -> Result<(), HttpError> {
        let (path, text) = (self.path.clone(), serde_json::to_vec_pretty(all)?);
        let shown = self.path.display();
        tokio::task::spawn_blocking(move || Self::write(&path, &text))
            .await?
            .map_err(|e| HttpError::internal(format!("can't write {shown}: {e}")))
    }
}

/// A [`PluginStore`] without its type.
pub(crate) trait AnyStore: Send + Sync {
    fn load(&self) -> BoxFuture<'_, Result<PluginData, HttpError>>;
    fn save<'a>(&'a self, all: &'a PluginData) -> BoxFuture<'a, Result<(), HttpError>>;
}

impl<S: PluginStore> AnyStore for S {
    fn load(&self) -> BoxFuture<'_, Result<PluginData, HttpError>> {
        Box::pin(PluginStore::load(self))
    }
    fn save<'a>(&'a self, all: &'a PluginData) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(PluginStore::save(self, all))
    }
}
