use hive_core::{Html, HttpError, IntoResponse, Response, StatusCode, abort, header, request};

use crate::hooks::admin;
use crate::plugin::{Ctx, Health, Plugin, PluginInfo, Setting, Settings, escape};

/// Seconds after which a search engine may come back.
const COME_BACK: u32 = 3600;

/// Shows visitors a message instead of the site. People who are logged in to the panel see the
/// site as usual.
#[derive(Debug, Default)]
pub struct Maintenance;

impl Maintenance {
    pub fn new() -> Self {
        Self
    }
}

impl Plugin for Maintenance {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("maintenance", "Maintenance")
            .about("Shows visitors a message instead of the site. You still see the site yourself.")
            .group("Site")
            .icon("wrench")
            .setting(
                Setting::text("title", "Heading")
                    .required()
                    .default("We'll be right back"),
            )
            .setting(
                Setting::long("message", "Message")
                    .default("We are working on this site. Please try again later."),
            )
            .setting(
                Setting::long("open", "Addresses that stay open")
                    .help("One per line. /static/ also keeps everything below it open."),
            )
    }

    /// So nobody forgets to switch it off.
    fn health(&self, _settings: &Settings) -> Health {
        Health::Warning("Visitors can't see the site now.".to_string())
    }

    async fn on_request(&self, settings: &Ctx) -> Result<Option<Response>, HttpError> {
        let req = request();
        let stays_open = settings
            .get("open")
            .lines()
            .map(str::trim)
            .filter(|open| open.starts_with('/'))
            .any(|open| {
                req.path() == open || (open.ends_with('/') && req.path().starts_with(open))
            });
        if stays_open || admin().who().await.is_some() {
            return Ok(None);
        }
        let (title, message) = (settings.get("title"), settings.get("message"));
        if !req.wants_html() {
            let err = abort(503, title);
            return Err(err.with_header(header::RETRY_AFTER, COME_BACK.into()));
        }
        let page = format!(
            "<!doctype html>\n<html lang=\"en\">\n<meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
             <title>{title}</title>\n\
             <style>body{{font:18px/1.6 system-ui,sans-serif;max-width:34rem;margin:20vh auto 0;\
             padding:0 24px;color:#1b2422;background:#f3f6f4}}p{{white-space:pre-line}}</style>\n\
             <h1>{title}</h1>\n<p>{message}</p>\n</html>\n",
            title = escape(title),
            message = escape(message),
        );
        Ok(Some(
            Html(page)
                .into_response()
                .with_status(StatusCode::SERVICE_UNAVAILABLE)
                .header(header::RETRY_AFTER, COME_BACK)
                .header(header::CACHE_CONTROL, "no-store"),
        ))
    }
}
