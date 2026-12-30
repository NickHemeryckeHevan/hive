//! The question which cookies someone wants.

use hive_admin::{Consent, Ctx, Head, Plugin, PluginInfo, Route, Setting, Settings, Widget, Wrong};
use hive_core::{HttpError, Reply, Request};
use serde_json::json;

use crate::util::{file, is_path};

const BOTTOM: &str = "Along the bottom";
const CORNER: &str = "In the corner";

/// The texts, with what they are for and what they say if nobody changes them.
const TEXTS: &[(&str, &str, &str)] = &[
    ("title", "Title", "Cookies on this site"),
    (
        "text",
        "Text",
        "Some parts of this site use cookies that it can do without. You choose which ones we may use.",
    ),
    ("accept", "Button for yes", "Accept all"),
    ("refuse", "Button for no", "Only necessary"),
    ("choose", "Button to choose", "Choose"),
    ("save", "Button after choosing", "Save my choice"),
    (
        "statistics",
        "What statistics are",
        "Statistics: to see how people use the site",
    ),
    (
        "marketing",
        "What marketing is",
        "Marketing: to show you ads that fit, also on other sites",
    ),
];

/// Asks visitors before a plugin loads something that needs their consent, and loads it after a yes.
///
/// It needs nothing in your frontend. A link to change the choice later is `<a href="#" data-cookies>`.
#[derive(Default)]
pub struct Cookies;

impl Cookies {
    pub fn new() -> Self {
        Self
    }
}

impl Plugin for Cookies {
    fn info(&self) -> PluginInfo {
        let mut info = PluginInfo::new("cookie", "Cookie banner")
            .about("Asks visitors before anything is loaded that needs their consent.")
            .group("Site")
            .icon("shield")
            .setting(
                Setting::choice("place", "Place", [BOTTOM, CORNER])
                    .help("It only shows if there is something to ask."),
            )
            .setting(
                Setting::text("page", "Page about privacy")
                    .help("Such as /privacy. The plugin Privacy makes one at /_p/privacy/page."),
            )
            .setting(Setting::text("page_label", "Name of that link").default("Read more"))
            .setting(
                Setting::number("days", "Ask again after, in days")
                    .min(1.0)
                    .max(395.0)
                    .default("180"),
            )
            .setting(
                Setting::switch("also-statistics", "Also ask about statistics")
                    .help("For something your site loads itself, without a plugin."),
            )
            .setting(Setting::switch(
                "also-marketing",
                "Also ask about marketing",
            ));
        for (key, label, text) in TEXTS {
            let setting = match *key {
                "text" => Setting::long(*key, *label),
                _ => Setting::text(*key, *label),
            };
            info = info.setting(setting.default(*text).required());
        }
        info
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let page = settings.get("page").trim();
        match page.is_empty() || is_path(page) || page.starts_with("https://") {
            true => Ok(()),
            false => Err(Wrong::at("page", "Start with / or https://.")),
        }
    }

    fn head(&self, _settings: &Settings, head: &mut Head) {
        head.link("stylesheet", "/_p/cookie/cookies.css");
        head.script("/_p/cookie/cookies.js");
    }

    fn widget(&self, settings: &Settings) -> Option<Widget> {
        let also = ["statistics", "marketing"].into_iter();
        let also: Vec<&str> = also
            .filter(|kind| settings.is_on(&format!("also-{kind}")))
            .collect();
        let mut data = json!({
            "place": if settings.get("place") == CORNER { "corner" } else { "bottom" },
            "page": settings.get("page").trim(),
            "page_label": settings.get("page_label"),
            "days": settings.number("days").unwrap_or(180.0),
            "also": also,
        });
        for (key, _, _) in TEXTS {
            data[*key] = settings.get(key).into();
        }
        Some(Widget::new(Consent::Necessary, data))
    }

    fn routes(&self) -> Vec<Route> {
        let all = ["cookies.js", "cookies.css"];
        all.map(|path| Route::get(path).per_minute(300)).into()
    }

    async fn on_route(&self, _ctx: &Ctx, path: &str, _req: Request) -> Reply {
        match path {
            "cookies.js" => Ok(file(include_str!("../web/cookies.js"), "text/javascript")),
            "cookies.css" => Ok(file(include_str!("../web/cookies.css"), "text/css")),
            _ => Err(HttpError::not_found("Not Found")),
        }
    }
}
