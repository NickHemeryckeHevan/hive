//! Asks the app for every page, as a visitor would, and says what can be better.
//!
//! This stays inside the app: nothing goes over the network, and links to other sites are not
//! followed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use hive_core::http::{Request, Uri};
use hive_core::{Body, CompiledApp, HttpError, PeerAddr, header, try_app};

use super::html::{self, Seen};

const MOST_PAGES: usize = 500;
const MOST_LINKS: usize = 2_000;
const LARGEST: usize = 4 * 1024 * 1024;
const SLOW: Duration = Duration::from_secs(1);
/// One page that hangs must not stop the rest.
const PATIENCE: Duration = Duration::from_secs(10);

pub(crate) struct Report {
    pages: usize,
    /// Pages of the site that were not looked at, because there are too many.
    left: usize,
    links: usize,
    pub broken: usize,
    /// What to do, for each page that needs something.
    todo: BTreeMap<String, Vec<String>>,
}

impl Report {
    pub fn in_words(&self) -> String {
        let fine = self.pages - self.todo.len();
        let mut said = format!("{fine} of {} pages are fine", self.pages);
        said += &match self.broken {
            0 => ", and nothing is broken.".to_string(),
            1 => ". 1 page or link is broken.".to_string(),
            many => format!(". {many} pages or links are broken."),
        };
        said += &format!(" {} other links on the site were tried.", self.links);
        if self.left > 0 {
            said += &format!(" {} more pages were not looked at.", self.left);
        }
        said
    }

    pub fn rows(&self) -> Vec<Vec<String>> {
        let rows = self.todo.iter();
        rows.map(|(page, todo)| vec![page.clone(), todo.join(" ")])
            .collect()
    }
}

/// Another visitor for every page, or a `RateLimit` of the app would stop this halfway. These are
/// addresses that nobody has: they are kept for documentation.
fn someone() -> PeerAddr {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let address = Ipv6Addr::new(0x2001, 0xdb8, 0, next, 0, 0, 0, 1);
    PeerAddr(SocketAddr::from((address, 0)))
}

struct Got {
    status: u16,
    to: Option<String>,
    page: Option<String>,
    took: Duration,
}

async fn ask(app: &CompiledApp, path: &str) -> Result<Got, String> {
    let request = Request::get(path)
        .header(header::ACCEPT, "text/html")
        .header(header::USER_AGENT, "Hive-SEO")
        .extension(someone());
    let request = request.body(Body::empty());
    let request = request.map_err(|_| "is not an address".to_string())?;
    let started = Instant::now();
    let work = async {
        let answer = app.handle_http_request(request).await;
        let status = answer.status().as_u16();
        let text = |name| {
            let value = answer.headers().get(name);
            value.and_then(|v| v.to_str().ok()).map(str::to_string)
        };
        let to = text(header::LOCATION);
        let is_page = text(header::CONTENT_TYPE).is_some_and(|v| v.starts_with("text/html"));
        let page = match is_page {
            true => answer.into_inner().into_body().collect_bytes(LARGEST).await,
            false => return (status, to, None),
        };
        let page = page
            .ok()
            .map(|page| String::from_utf8_lossy(&page).into_owned());
        (status, to, page)
    };
    let done = tokio::time::timeout(PATIENCE, work).await;
    let (status, to, page) = done.map_err(|_| "gives no answer".to_string())?;
    let took = started.elapsed();
    Ok(Got {
        status,
        to,
        page,
        took,
    })
}

/// The path a link leads to on this site: without what comes after a `#`.
fn on_site(link: &str, from: &str, site: &str) -> Option<String> {
    let link = link.trim();
    let link = link.split('#').next().unwrap_or_default();
    let path = match link.strip_prefix(site).filter(|_| !site.is_empty()) {
        Some("") => "/".to_string(),
        Some(rest) if rest.starts_with(['/', '?']) => rest.to_string(),
        Some(_) => return None,
        None if link.is_empty() || link.starts_with("//") => return None,
        None if link.starts_with('/') => link.to_string(),
        None if link.starts_with('?') => {
            format!("{}{link}", from.split('?').next().unwrap_or_default())
        }
        // `mailto:`, `https:` and so on.
        None if link
            .split(['/', '?'])
            .next()
            .is_some_and(|start| start.contains(':')) =>
        {
            return None;
        }
        None => {
            let folder = from.split('?').next().unwrap_or_default();
            let folder = folder.rsplit_once('/').map_or("", |(folder, _)| folder);
            let mut parts: Vec<&str> = folder.split('/').collect();
            let (path, query) = match link.split_once('?') {
                Some((path, query)) => (path, format!("?{query}")),
                None => (link, String::new()),
            };
            let mut steps = path.split('/').peekable();
            while let Some(step) = steps.next() {
                match step {
                    "." | ".." => {
                        if step == ".." && parts.len() > 1 {
                            parts.pop();
                        }
                        if steps.peek().is_none() {
                            parts.push("");
                        }
                    }
                    step => parts.push(step),
                }
            }
            format!("{}{query}", parts.join("/"))
        }
    };
    path.parse::<Uri>().is_ok().then_some(path)
}

fn judge(got: &Got, seen: &Seen, hidden: bool) -> Vec<String> {
    let mut todo = Vec::new();
    let mut say = |text: String| todo.push(text);
    match seen.titles.first().map(|title| title.chars().count()) {
        None | Some(0) => say("Give it a title.".into()),
        Some(long) if long > 60 => say(format!(
            "Make the title shorter: {long} letters, best at most 60."
        )),
        _ => {}
    }
    match seen.descriptions.as_slice() {
        [] => say("Write a description.".into()),
        [one] if one.is_empty() => say("Write a description.".into()),
        [one] if one.chars().count() > 160 => {
            let long = one.chars().count();
            say(format!(
                "Make the description shorter: {long} letters, best at most 160."
            ));
        }
        [_] => {}
        _ => say("It has two descriptions: remove one.".into()),
    }
    match seen.headings {
        0 => say("Give it a main heading (h1).".into()),
        1 => {}
        many => say(format!("Use one main heading (h1) instead of {many}.")),
    }
    match seen.no_alt {
        0 => {}
        1 => say("Describe 1 picture (alt).".into()),
        many => say(format!("Describe {many} pictures (alt).")),
    }
    if !seen.language {
        say("Say in which language it is: <html lang=\"en\">.".into());
    }
    if seen.hidden && !hidden {
        say("It is kept out of search engines (noindex).".into());
    }
    if got.took > SLOW {
        say(format!(
            "Make it faster: it took {:.1} seconds.",
            got.took.as_secs_f64()
        ));
    }
    todo
}

pub(crate) async fn look(
    mut pages: Vec<String>,
    site: &str,
    hidden: bool,
) -> Result<Report, HttpError> {
    let app = try_app().ok_or_else(|| HttpError::internal("the check runs inside an app"))?;
    let left = pages.len().saturating_sub(MOST_PAGES);
    pages.truncate(MOST_PAGES);
    let mut report = Report {
        pages: pages.len(),
        left,
        links: 0,
        broken: 0,
        todo: BTreeMap::new(),
    };
    let mut titles: HashMap<String, String> = HashMap::new();
    // Where each link was first seen.
    let mut links: Vec<(String, String)> = Vec::new();
    let mut known: HashSet<String> = pages.iter().cloned().collect();
    for path in &pages {
        let mut todo = Vec::new();
        match ask(&app, path).await {
            Err(why) => {
                report.broken += 1;
                todo.push(format!("It {why}."));
            }
            Ok(Got {
                status,
                to: Some(to),
                ..
            }) if (300..400).contains(&status) => {
                todo.push(format!(
                    "It sends people on to {to}: put that in the list instead."
                ));
            }
            // Too busy. That says nothing about the page.
            Ok(got) if got.status == 429 => {
                report.pages -= 1;
                report.left += 1;
            }
            Ok(got) if !(200..300).contains(&got.status) => {
                report.broken += 1;
                todo.push(format!("It is broken: it answers {}.", got.status));
            }
            Ok(got) => {
                if let Some(page) = &got.page {
                    let seen = html::read(page);
                    todo = judge(&got, &seen, hidden);
                    let title = seen.titles.first().filter(|title| !title.is_empty());
                    if let Some(title) = title {
                        match titles.get(title) {
                            Some(other) => {
                                todo.push(format!("Give it another title than {other}."));
                            }
                            None => {
                                titles.insert(title.clone(), path.clone());
                            }
                        }
                    }
                    for link in &seen.links {
                        let Some(to) = on_site(link, path, site) else {
                            continue;
                        };
                        if links.len() < MOST_LINKS && known.insert(to.clone()) {
                            links.push((to, path.clone()));
                        }
                    }
                }
            }
        }
        if !todo.is_empty() {
            report.todo.insert(path.clone(), todo);
        }
    }
    report.links = links.len();
    for (to, from) in links {
        let problem = match ask(&app, &to).await {
            Err(why) => why,
            // Such as a page for people who log in: that is not broken.
            Ok(got) if matches!(got.status, 404 | 410 | 500..) => format!("answers {}", got.status),
            Ok(_) => continue,
        };
        report.broken += 1;
        let text = format!("Fix the link to {to}: it {problem}.");
        report.todo.entry(from).or_default().push(text);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_on_the_site() {
        let site = "https://a.example";
        let to = |link: &str| on_site(link, "/shop/ferns?page=2", site);
        for (link, path) in [
            ("/x#top", "/x"),
            ("https://a.example", "/"),
            ("https://a.example/y?z=1", "/y?z=1"),
            ("moss", "/shop/moss"),
            ("../about", "/about"),
            ("../../../about", "/about"),
            ("./", "/shop/"),
            ("..", "/"),
            ("?page=3", "/shop/ferns?page=3"),
            ("moss?a=b/../c", "/shop/moss?a=b/../c"),
        ] {
            assert_eq!(to(link).as_deref(), Some(path), "{link}");
        }
        for link in [
            "#top",
            "",
            "//b.example",
            "mailto:a@b.example",
            "https://b.example/",
            "https://a.example.evil/",
            "tel:123",
            "/a b",
        ] {
            assert_eq!(to(link), None, "{link}");
        }
    }
}
