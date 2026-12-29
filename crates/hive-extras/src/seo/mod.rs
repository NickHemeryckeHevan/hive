//! Being found: a sitemap, what search engines and chats show, and a check of every page.

mod check;
mod html;

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hive_admin::{Ctx, Head, Health, Job, Plugin, PluginInfo, Screen, Setting, Settings, Wrong};
use hive_core::{BoxFuture, HttpError, IntoResponse, Method, Response, header, request};

use check::Report;

/// What a sitemap may hold.
const MOST_PAGES: usize = 50_000;

type Finder =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<SitePage>, HttpError>> + Send + Sync + 'static>;

/// Makes `/sitemap.xml` and `/robots.txt`, adds what search engines and chats show to your pages,
/// and looks at every page each day.
///
/// ```ignore
/// Admin::new().plugin(Seo::new().pages(|| async {
///     let all: Vec<Article> = db().all("SELECT * FROM articles", params![]).await?;
///     Ok(all.iter().map(|a| SitePage::new(format!("/articles/{}", a.id))).collect())
/// }))
/// ```
#[derive(Default)]
pub struct Seo {
    pages: Option<Finder>,
    report: Mutex<Option<Report>>,
}

/// A page of your site, for the sitemap.
#[derive(Debug, Clone, PartialEq)]
pub struct SitePage {
    path: String,
    changed: Option<String>,
}

impl SitePage {
    /// `SitePage::new("/articles/7")`
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            changed: None,
        }
    }

    /// The day it last changed, as `2026-12-29`.
    pub fn changed(mut self, day: impl Into<String>) -> Self {
        self.changed = Some(day.into());
        self
    }
}

/// What people filled in about one page.
#[derive(Debug, PartialEq)]
struct Line<'a> {
    path: &'a str,
    about: &'a str,
    image: &'a str,
}

fn lines(text: &str) -> impl Iterator<Item = (usize, Line<'_>)> {
    let filled = text.lines().enumerate().map(|(at, l)| (at + 1, l.trim()));
    filled.filter(|(_, l)| !l.is_empty()).map(|(at, line)| {
        let mut parts = line.splitn(3, '|').map(str::trim);
        let mut next = || parts.next().unwrap_or_default();
        let (path, about, image) = (next(), next(), next());
        (at, Line { path, about, image })
    })
}

/// The address of the site without a `/` at the end.
fn site(settings: &Settings) -> &str {
    settings.get("site").trim().trim_end_matches('/')
}

fn is_site(text: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || ".-:".contains(c);
    let host = text
        .strip_prefix("https://")
        .or(text.strip_prefix("http://"));
    host.is_some_and(|host| !host.is_empty() && host.chars().all(fits))
}

fn is_path(path: &str) -> bool {
    path.starts_with('/') && !path.starts_with("//") && !path.contains([' ', '#', '\\'])
}

impl Seo {
    pub fn new() -> Self {
        Self::default()
    }

    /// The pages that your app makes itself, such as one for every article. Asked again each time.
    pub fn pages<F, Fut>(mut self, pages: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<SitePage>, HttpError>> + Send + 'static,
    {
        self.pages = Some(Arc::new(move || Box::pin(pages())));
        self
    }

    fn report(&self) -> MutexGuard<'_, Option<Report>> {
        self.report.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The front page, those people filled in, and those of the app; each once.
    async fn all_pages(&self, settings: &Settings) -> Result<Vec<SitePage>, HttpError> {
        let mut all = vec![SitePage::new("/")];
        let typed = lines(settings.get("pages")).map(|(_, line)| SitePage::new(line.path));
        all.extend(typed);
        if let Some(pages) = &self.pages {
            all.extend(
                pages()
                    .await?
                    .into_iter()
                    .filter(|page| is_path(&page.path)),
            );
        }
        let mut seen = std::collections::HashSet::new();
        all.retain(|page| seen.insert(page.path.clone()));
        all.truncate(MOST_PAGES);
        Ok(all)
    }

    async fn sitemap(&self, settings: &Settings) -> Result<String, HttpError> {
        let mut xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n"
            .to_string();
        for page in self.all_pages(settings).await? {
            let at = escape(&format!("{}{}", site(settings), page.path));
            let changed = page.changed.map(|day| escape(&day));
            let changed = changed.map(|day| format!("<lastmod>{day}</lastmod>"));
            let changed = changed.unwrap_or_default();
            xml.push_str(&format!("<url><loc>{at}</loc>{changed}</url>\n"));
        }
        xml.push_str("</urlset>\n");
        Ok(xml)
    }

    async fn look(&self, settings: &Settings) -> Result<String, HttpError> {
        let pages = self.all_pages(settings).await?;
        let paths = pages.into_iter().map(|page| page.path).collect();
        let hidden = settings.is_on("hidden");
        let report = check::look(paths, site(settings), hidden).await?;
        let said = report.in_words();
        *self.report() = Some(report);
        Ok(said)
    }
}

fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;").replace('"', "&quot;")
}

fn robots(settings: &Settings) -> String {
    let own = settings.get("robots").trim();
    let own = match own.is_empty() {
        // Nothing to keep out. An empty rule says so.
        true => "Disallow:",
        false => own,
    };
    match settings.is_on("hidden") {
        // They have to read a page to see that they may not show it.
        true => "User-agent: *\nDisallow:\n".to_string(),
        false => format!(
            "User-agent: *\n{own}\n\nSitemap: {}/sitemap.xml\n",
            site(settings)
        ),
    }
}

impl Plugin for Seo {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("seo", "SEO")
            .about("Helps people find the site, and finds broken links and slow pages.")
            .group("Site")
            .icon("globe")
            .screen("SEO")
            .try_out()
            .setting(
                Setting::text("site", "Address of your site")
                    .required()
                    .help("Such as https://example.com."),
            )
            .setting(
                Setting::switch("hidden", "Keep this site out of search engines")
                    .help("For a site that isn't ready yet."),
            )
            .setting(Setting::long("pages", "Pages").help(
                "One per line: /about | What search engines show below the title | /photo.jpg. \
                 The picture is for chats and social media, and may be left out. Leave the text \
                 out for a page that has a description of its own.",
            ))
            .setting(
                Setting::text("name", "Name of the site").help("Shown by chats and social media."),
            )
            .setting(
                Setting::text("image", "Picture for pages without one")
                    .help("Best 1200 by 630 pixels."),
            )
            .setting(
                Setting::switch("canonical", "Tell the one address of each page")
                    .default("true")
                    .help("Switch it off if your pages already do."),
            )
            .setting(
                Setting::long("robots", "Extra lines for robots.txt").help(
                    "Such as Disallow: /search. Everyone can read them, so this hides nothing.",
                ),
            )
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        if !settings.get("site").is_empty() && !is_site(site(settings)) {
            let text = "Only https:// and the name of the site, without a page.";
            return Err(Wrong::at("site", text));
        }
        let fits =
            |image: &str| image.is_empty() || image.starts_with("https://") || is_path(image);
        if !fits(settings.get("image").trim()) {
            return Err(Wrong::at("image", "Start with / or https://."));
        }
        let mut seen = std::collections::HashSet::new();
        for (at, line) in lines(settings.get("pages")) {
            if !is_path(line.path) {
                let text = format!("Line {at}: start with / and use no spaces or #.");
                return Err(Wrong::at("pages", text));
            }
            if !fits(line.image) {
                let text = format!("Line {at}: the picture starts with / or https://.");
                return Err(Wrong::at("pages", text));
            }
            if !seen.insert(line.path) {
                let text = format!("Line {at}: {} is in the list twice.", line.path);
                return Err(Wrong::at("pages", text));
            }
        }
        Ok(())
    }

    async fn try_out(&self, ctx: &Ctx) -> Result<String, HttpError> {
        self.look(ctx).await
    }

    async fn on_request(&self, ctx: &Ctx) -> Result<Option<Response>, HttpError> {
        let req = request();
        if !matches!(req.method, Method::GET | Method::HEAD) {
            return Ok(None);
        }
        let (kind, text) = match req.path() {
            "/robots.txt" => ("text/plain; charset=utf-8", robots(ctx)),
            "/sitemap.xml" if !ctx.is_on("hidden") => {
                ("application/xml; charset=utf-8", self.sitemap(ctx).await?)
            }
            _ => return Ok(None),
        };
        let answer = text.into_response().header(header::CONTENT_TYPE, kind);
        Ok(Some(answer.header(header::CACHE_CONTROL, "max-age=300")))
    }

    fn head(&self, settings: &Settings, head: &mut Head) {
        if settings.is_on("hidden") {
            head.meta("robots", "noindex");
        }
    }

    fn page_head(&self, settings: &Settings, path: &str, head: &mut Head) {
        let site = site(settings);
        if settings.is_on("canonical") {
            head.link("canonical", &format!("{site}{path}"));
        }
        head.property("og:url", &format!("{site}{path}"));
        let name = settings.get("name").trim();
        if !name.is_empty() {
            head.property("og:site_name", name);
        }
        let typed = lines(settings.get("pages")).find(|(_, line)| line.path == path);
        let typed = typed.map(|(_, line)| line);
        let about = typed.as_ref().map(|line| line.about).unwrap_or_default();
        if !about.is_empty() {
            head.meta("description", about);
            head.property("og:description", about);
        }
        let own = typed.map(|line| line.image).unwrap_or_default();
        let image = if own.is_empty() {
            settings.get("image").trim()
        } else {
            own
        };
        match image {
            "" => {}
            path if path.starts_with('/') => {
                head.property("og:image", &format!("{site}{path}"));
                head.meta("twitter:card", "summary_large_image");
            }
            address => {
                head.property("og:image", address);
                head.meta("twitter:card", "summary_large_image");
            }
        }
    }

    fn jobs(&self) -> Vec<Job> {
        let every = Duration::from_secs(24 * 60 * 60);
        vec![Job::every(every, "look", "Look at every page").limit(Duration::from_secs(600))]
    }

    async fn run_job(&self, ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        self.look(ctx).await
    }

    fn health(&self, _settings: &Settings) -> Health {
        match self.report().as_ref().map_or(0, |report| report.broken) {
            0 => Health::Ok,
            1 => Health::Warning("A page or link is broken.".to_string()),
            many => Health::Warning(format!("{many} pages or links are broken.")),
        }
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        let report = self.report();
        let Some(report) = report.as_ref() else {
            let text = "The pages were not looked at yet. That happens soon after you switch this \
                        on, and then every day. “Try it” in the plugin store does it now.";
            return Ok(Screen::new().text(text));
        };
        Ok(Screen::new().text(report.in_words()).table(
            ["Page", "What to do"],
            report.rows(),
            "Nothing to do: every page is fine.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(pairs: &[(&str, &str)]) -> Settings {
        pairs.iter().map(|(k, v)| (*k, *v)).collect()
    }

    #[test]
    fn mistakes_are_told() {
        let seo = Seo::new();
        let wrong = |key: &str, value: &str| {
            let all = settings(&[("site", "https://a.example"), (key, value)]);
            seo.check(&all).err().map(|w| format!("{w:?}"))
        };
        assert_eq!(wrong("pages", "/ | Hi\n\n/b | There | /x.png"), None);
        assert!(wrong("pages", "/a\nb").unwrap().contains("Line 2: start"));
        assert!(wrong("pages", "/a\n/a").unwrap().contains("twice"));
        assert!(wrong("pages", "/a | | x.png").unwrap().contains("picture"));
        assert!(wrong("site", "https://a.example/page").is_some());
        assert!(wrong("site", "a.example").is_some());
    }

    #[test]
    fn robots_file() {
        let open = settings(&[("site", "https://a.example/")]);
        let text = "User-agent: *\nDisallow:\n\nSitemap: https://a.example/sitemap.xml\n";
        assert_eq!(robots(&open), text);
        assert!(!robots(&settings(&[("hidden", "true")])).contains("Sitemap"));
    }
}
