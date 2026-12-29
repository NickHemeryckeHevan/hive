#![doc = include_str!("../README.md")]

#[cfg(feature = "backup")]
pub mod backup;
#[cfg(feature = "forms")]
mod forms;
#[cfg(feature = "unlock")]
mod lock;
#[cfg(feature = "seo")]
mod seo;

#[cfg(feature = "backup")]
pub use backup::Backup;
#[cfg(feature = "forms")]
pub use forms::{Form, Forms};
#[cfg(feature = "unlock")]
pub use lock::{check as check_backup, unpack as open_backup};
#[cfg(feature = "seo")]
pub use seo::{Seo, SitePage};
