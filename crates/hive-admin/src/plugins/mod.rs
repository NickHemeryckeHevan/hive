//! Plugins that come with Hive. Add the ones you want to offer:
//! `Admin::new().plugin(Redirects::new()).plugin(Maintenance::new())`.

mod maintenance;
mod redirects;
#[cfg(feature = "webhook")]
mod webhook;

pub use maintenance::Maintenance;
pub use redirects::Redirects;
#[cfg(feature = "webhook")]
pub use webhook::Webhook;
