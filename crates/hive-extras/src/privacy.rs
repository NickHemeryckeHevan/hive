//! What this site does with data about people, in one place.

use std::fmt::Write;

use hive_admin::{
    Consent, Ctx, Health, Need, Plugin, PluginInfo, Route, Screen, Setting, Settings, Wrong, admin,
};
use hive_core::{HttpError, IntoResponse, Reply, Request, json};
use serde::Serialize;

use crate::util::{escape, file, is_email, page};

/// Shows what the plugins that are on do with data about people, and makes a page about it for
/// visitors at `/_p/privacy/page`.
///
/// It knows the plugins, and not what your app itself does: people write that down in the settings. The
/// page never says that nothing is kept or sent, as this plugin can't know that.
#[derive(Default)]
pub struct Privacy;

impl Privacy {
    pub fn new() -> Self {
        Self
    }
}

/// `What | Why | How long`
#[derive(Debug, PartialEq, Serialize)]
struct Line {
    what: String,
    why: String,
    how_long: String,
}

/// Someone else who gets data.
#[derive(Debug, PartialEq, Serialize)]
struct Other {
    who: String,
    why: String,
    /// Only after the visitor agreed.
    asked: bool,
}

#[derive(Serialize)]
struct Overview {
    name: String,
    email: String,
    address: String,
    keeps: Vec<Line>,
    others: Vec<Other>,
    updated: String,
}

fn parts(text: &str) -> impl Iterator<Item = (usize, Vec<String>)> {
    let lines = text.lines().enumerate().map(|(at, l)| (at + 1, l.trim()));
    let lines = lines.filter(|(_, l)| !l.is_empty());
    lines.map(|(at, l)| (at, l.split('|').map(|p| p.trim().to_string()).collect()))
}

/// What a plugin tells the owner, for a visitor: `your mail server` is `our mail server` to them. Nothing
/// when it only says something to the owner.
fn for_visitors(who: &str) -> Option<String> {
    let who = who.split(", if you").next().unwrap_or_default();
    match who.strip_prefix("your ") {
        Some(rest) => Some(format!("our {rest}")),
        None => (!who.split(' ').any(|word| word == "you")).then(|| who.to_string()),
    }
}

fn overview(ctx: &Ctx) -> Overview {
    let keeps = parts(ctx.get("keeps")).map(|(_, parts)| {
        let mut parts = parts.into_iter();
        let mut next = || parts.next().unwrap_or_default();
        Line {
            what: next(),
            why: next(),
            how_long: next(),
        }
    });
    let mut others: Vec<Other> = parts(ctx.get("others"))
        .map(|(_, parts)| {
            let mut parts = parts.into_iter();
            let mut next = || parts.next().unwrap_or_default();
            Other {
                who: next(),
                why: next(),
                asked: false,
            }
        })
        .collect();
    for plugin in admin().plugins_on() {
        for need in &plugin.needs {
            let (who, asked) = match need {
                Need::SendsTo(who) => (who.clone(), false),
                Need::LoadsInBrowser(host) => (host.clone(), !plugin.asks.is_empty()),
                _ => continue,
            };
            let (who, why) = match for_visitors(&who) {
                Some(who) => (who, plugin.name.clone()),
                None => (plugin.name.clone(), String::new()),
            };
            // What people wrote about it says more.
            if !others.iter().any(|other| other.who == who) {
                others.push(Other { who, why, asked });
            }
        }
    }
    Overview {
        name: ctx.get("name").to_string(),
        email: ctx.get("email").trim().to_string(),
        address: ctx.get("address").to_string(),
        keeps: keeps.collect(),
        others,
        updated: ctx.get("updated").to_string(),
    }
}

/// The page for visitors, as HTML.
fn statement(all: &Overview) -> String {
    let mut html = String::from("<main><h1>Privacy</h1>");
    let (name, email) = (escape(&all.name), escape(&all.email));
    let address = match all.address.trim() {
        "" => String::new(),
        address => format!(", {}", escape(address)),
    };
    let _ = write!(
        html,
        "<p>This site is of {name}{address}. Questions about your data? Write to \
         <a href=\"mailto:{email}\">{email}</a>.</p><h2>What we keep</h2>"
    );
    match all.keeps.is_empty() {
        true => {
            let _ = write!(
                html,
                "<p>This isn't written down here yet. Ask us at <a href=\"mailto:{email}\">{email}</a>.</p>"
            );
        }
        false => {
            html.push_str("<ul>");
            for line in &all.keeps {
                let _ = write!(html, "<li><b>{}</b>", escape(&line.what));
                if !line.why.is_empty() {
                    let _ = write!(html, ": {}", escape(&line.why));
                }
                if !line.how_long.is_empty() {
                    let _ = write!(html, " (kept for {})", escape(&line.how_long));
                }
                html.push_str("</li>");
            }
            html.push_str("</ul>");
        }
    }
    match all.others.is_empty() {
        true => {}
        false => {
            html.push_str("<h2>Who else gets data</h2><ul>");
            for other in &all.others {
                let _ = write!(html, "<li><b>{}</b>", escape(&other.who));
                if !other.why.is_empty() {
                    let _ = write!(html, ": {}", escape(&other.why));
                }
                if other.asked {
                    html.push_str(", only if you agreed to it");
                }
                html.push_str("</li>");
            }
            html.push_str("</ul>");
        }
    }
    let _ = write!(
        html,
        "<h2>What you can ask</h2><p>You can ask which data we have about you, and have it corrected or \
         erased. You can also object to how we use it, or take back a yes that you gave. Write to \
         <a href=\"mailto:{email}\">{email}</a>. If you don't agree with our answer, you can go to the data \
         protection authority of your country.</p>"
    );
    if !all.updated.is_empty() {
        let _ = write!(html, "<p>Last changed on {}.</p>", escape(&all.updated));
    }
    html.push_str("</main>");
    html
}

impl Plugin for Privacy {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("privacy", "Privacy")
            .about("Shows what the site does with data about people, and makes a page about it.")
            .group("Site")
            .icon("shield")
            .screen("Privacy")
            .setting(Setting::text("name", "Name of your company or club").required())
            .setting(Setting::text("email", "Email address for questions").required())
            .setting(Setting::text("address", "Address"))
            .setting(Setting::long("keeps", "What you keep").help(
                "One per line: What | Why | How long. Such as: Orders | to deliver them and for \
                 the taxes | 7 years.",
            ))
            .setting(Setting::long("others", "Who else gets data").help(
                "One per line: Who | Why. Such as: Our bookkeeper | to do the books. The plugins \
                 that are on add themselves.",
            ))
            .setting(Setting::date("updated", "Last changed on"))
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let email = settings.get("email").trim();
        if !email.is_empty() && !is_email(email) {
            return Err(Wrong::at("email", "This is not an email address."));
        }
        for (key, most) in [("keeps", 3), ("others", 2)] {
            if let Some((at, _)) = parts(settings.get(key)).find(|(_, p)| p.len() > most) {
                let text = format!("Line {at}: use at most {most} parts, with | between them.");
                return Err(Wrong::at(key, text));
            }
        }
        Ok(())
    }

    fn health(&self, settings: &Settings) -> Health {
        match settings.get("keeps").trim().is_empty() {
            true => Health::Warning(
                "Write down what you keep: the page for visitors says it is missing.".into(),
            ),
            false => Health::Ok,
        }
    }

    fn routes(&self) -> Vec<Route> {
        vec![
            Route::get("page").per_minute(120),
            Route::get("page.css").per_minute(300),
            Route::get("overview.json").per_minute(120),
        ]
    }

    async fn on_route(&self, ctx: &Ctx, path: &str, _req: Request) -> Reply {
        Ok(match path {
            "page" => page("Privacy", "page.css", "", &statement(&overview(ctx))),
            "page.css" => file(include_str!("../web/page.css"), "text/css"),
            "overview.json" => json!(overview(ctx)).into_response(),
            _ => return Err(HttpError::not_found("Not Found")),
        })
    }

    async fn screen(&self, ctx: &Ctx) -> Result<Screen, HttpError> {
        let plugins = admin().plugins_on();
        let mut screen = Screen::new();
        let asks: Vec<&str> = plugins
            .iter()
            .filter(|p| !p.asks.is_empty())
            .map(|p| p.name.as_str())
            .collect();
        if !asks.is_empty() && !plugins.iter().any(|p| p.key == "cookie") {
            screen = screen.text(format!(
                "Needs a yes from visitors: {}. The cookie banner is off, so your frontend has \
                 to ask, or it is never loaded.",
                asks.join(", ")
            ));
        }
        let rows = plugins.iter().filter_map(|plugin| {
            let needs: Vec<String> = plugin
                .needs
                .iter()
                .filter(|n| **n != Need::PublicPages && **n != Need::CostsMoney)
                .map(Need::in_words)
                .collect();
            let asks = plugin.asks.iter().map(|consent| match consent {
                Consent::Statistics => "statistics",
                _ => "marketing",
            });
            let asks: Vec<&str> = asks.collect();
            let asks = if asks.is_empty() {
                "No".to_string()
            } else {
                format!("Yes, for {}", asks.join(" and "))
            };
            (!needs.is_empty()).then(|| vec![plugin.name.clone(), needs.join(" "), asks])
        });
        let all = overview(ctx);
        let keeps = all
            .keeps
            .into_iter()
            .map(|line| vec![line.what, line.why, line.how_long]);
        Ok(screen
            .table(
                ["Plugin", "What it does", "Asks visitors first"],
                rows.collect(),
                "No plugin that is on does anything with data about people.",
            )
            .table(
                ["What you keep", "Why", "How long"],
                keeps.collect(),
                "You didn't write down yet what you keep. Do that in the settings of this plugin.",
            )
            .text(
                "Visitors read this at /_p/privacy/page. It is a start and no legal advice: let someone \
                 who knows the rules read it. “Find a person”, under Plugins, shows and erases \
                 what is kept about one person.",
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_shows_what_people_wrote_and_nothing_else() {
        let html = statement(&Overview {
            name: "<b>Fern & co</b>".into(),
            email: "hi@a.example".into(),
            address: String::new(),
            keeps: vec![Line {
                what: "Orders".into(),
                why: String::new(),
                how_long: "7 years".into(),
            }],
            others: vec![Other {
                who: "maps.example".into(),
                why: "Map".into(),
                asked: true,
            }],
            updated: String::new(),
        });
        assert!(html.contains("&lt;b&gt;Fern &amp; co&lt;/b&gt;.") && !html.contains("<b>Fern"));
        let nothing = statement(&Overview {
            name: "Fern".into(),
            email: "hi@a.example".into(),
            address: String::new(),
            keeps: Vec::new(),
            others: Vec::new(),
            updated: String::new(),
        });
        assert!(nothing.contains("written down here yet") && !nothing.contains("Who else"));
        assert_eq!(for_visitors("your mail server").unwrap(), "our mail server");
        assert_eq!(
            for_visitors("Mollie, if you fill in its key").unwrap(),
            "Mollie"
        );
        assert_eq!(for_visitors("the address you fill in"), None);
        assert!(html.contains("<b>Orders</b> (kept for 7 years)"));
        assert!(html.contains("<b>maps.example</b>: Map, only if you agreed to it"));
        assert!(!html.contains("Last changed"));
    }
}
