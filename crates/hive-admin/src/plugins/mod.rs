//! Plugins that come with Hive. Add the ones you want to offer:
//! `Admin::new().plugin(Redirects::new()).plugin(Maintenance::new())`.

mod maintenance;
mod redirects;
#[cfg(feature = "sign-in")]
pub(crate) mod sign_in;
pub(crate) mod undo;
#[cfg(feature = "webhook")]
mod webhook;

pub use maintenance::Maintenance;
pub use redirects::Redirects;
#[cfg(feature = "sign-in")]
pub use sign_in::SignIn;
pub use undo::Undo;
#[cfg(feature = "webhook")]
pub use webhook::Webhook;
