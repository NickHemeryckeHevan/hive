//! Which frontend draws the panel, and the page of a frontend that is the project's own.

use std::path::PathBuf;
use std::sync::Arc;

use hive_core::{
    Blueprint, Html, HttpError, IntoResponse, Method, PathParams, Reply, Request, header,
};
use hive_static::send_from_directory;

use crate::panel::Panel;
use crate::{api, pages};

/// Who draws the panel.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Front {
    /// Hive, with HTML made on the server. Nothing to build, and it works without JavaScript.
    #[default]
    Static,
    /// A frontend of your own project, such as React or Vue: `hive admin front --write` makes one.
    ///
    /// `html` is the built page. Hive sends it for every address of the panel, sends the scripts,
    /// styles and images in the same folder too, and gives the data below `/admin/api/`.
    App { html: PathBuf },
}

impl Front {
    /// `Front::app("web/dist-admin/admin.html")`
    pub fn app(html: impl Into<PathBuf>) -> Self {
        Self::App { html: html.into() }
    }

    pub(crate) fn add_routes(
        &self,
        blueprint: Blueprint,
        panel: &Arc<Panel>,
    ) -> Result<Blueprint, String> {
        let blueprint = add_tools(blueprint, panel);
        match self {
            Self::Static => pages::add_routes(blueprint, panel),
            Self::App { html } => {
                let html = Arc::new(html.clone());
                Ok(add_app(api::add_routes(blueprint, panel), html))
            }
        }
    }

    /// Only our own files: no inline scripts or styles, in no front.
    pub(crate) fn content_security_policy(&self, tool: bool) -> &'static str {
        match self {
            _ if tool => {
                "default-src 'none'; script-src 'self'; style-src 'self'; \
                 img-src 'self' data:; font-src 'self'; connect-src 'self'; form-action 'self'; \
                 base-uri 'none'; frame-ancestors 'self'"
            }
            Self::Static => {
                "default-src 'none'; script-src 'self'; style-src 'self'; \
                 img-src 'self' data:; frame-src 'self'; form-action 'self'; base-uri 'none'; \
                 frame-ancestors 'none'"
            }
            Self::App { .. } => {
                "default-src 'none'; script-src 'self'; style-src 'self'; \
                 img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-src 'self'; \
                 form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
            }
        }
    }
}

/// Below the address of the panel: the pages that plugins made themselves.
pub(crate) const TOOL: &str = "/_tool/";

/// In the session: why someone could not log in at Google or Microsoft.
#[cfg(feature = "sign-in")]
const PROBLEM: &str = "_admin_problem";

/// What to say on the login page, once.
pub(crate) fn take_problem() -> Option<String> {
    #[cfg(feature = "sign-in")]
    return hive_session::session()
        .get(PROBLEM)
        .inspect(|_: &String| drop(hive_session::session().remove(PROBLEM)));
    #[cfg(not(feature = "sign-in"))]
    None
}

/// To Google or Microsoft, and back.
#[cfg(feature = "sign-in")]
fn add_ways(blueprint: Blueprint, panel: &Arc<Panel>) -> Blueprint {
    use crate::plugins::sign_in;
    use hive_core::Redirect;

    let (leave, back) = (Arc::clone(panel), Arc::clone(panel));
    blueprint
        .add_route(
            "/login/<way>",
            vec![Method::GET],
            "sign_in",
            move |params: PathParams| {
                let panel = Arc::clone(&leave);
                async move {
                    let way: String = params.get("way")?;
                    let to = sign_in::leave(&panel, &way)?;
                    Reply::Ok(Redirect::see_other(to).into_response())
                }
            },
        )
        .add_route(
            "/login/<way>/back",
            vec![Method::GET],
            "sign_in_back",
            move |params: PathParams| {
                let panel = Arc::clone(&back);
                async move {
                    let way: String = params.get("way")?;
                    let to = match sign_in::come_back(&panel, &way).await {
                        Ok(next) => next,
                        Err(err) if [403, 429].contains(&err.status.as_u16()) => {
                            hive_session::session().set(PROBLEM, err.message)?;
                            format!("{}/login", panel.url)
                        }
                        Err(err) => return Err(err),
                    };
                    Reply::Ok(Redirect::see_other(to).into_response())
                }
            },
        )
}

/// The same in every front.
fn add_tools(blueprint: Blueprint, panel: &Arc<Panel>) -> Blueprint {
    #[cfg(feature = "sign-in")]
    let blueprint = add_ways(blueprint, panel);
    let panel = Arc::clone(panel);
    blueprint
        .add_route(
            "/_tool/panel.css",
            vec![Method::GET],
            "tool_css",
            || async { pages::css() },
        )
        .add_route(
            "/_tool/<key>/<path:rest>",
            vec![Method::GET, Method::POST],
            "tool",
            move |params: PathParams, req: Request| {
                api::inside(Arc::clone(&panel), |panel, _who| async move {
                    let (key, path): (String, String) = (params.get("key")?, params.get("rest")?);
                    panel.tool(&key, &path, req).await
                })
            },
        )
}

/// Files a built page can ask for. Anything else beside it stays private.
const PUBLIC: &[&str] = &[
    "js", "mjs", "css", "svg", "png", "jpg", "jpeg", "webp", "avif", "gif", "ico", "woff", "woff2",
];

fn add_app(blueprint: Blueprint, html: Arc<PathBuf>) -> Blueprint {
    let home = Arc::clone(&html);
    blueprint
        .add_route("/", vec![Method::GET], "home", move || {
            let html = Arc::clone(&home);
            async move { page(&html).await }
        })
        .add_route(
            "/<path:rest>",
            vec![Method::GET],
            "page",
            move |params: PathParams| {
                let html = Arc::clone(&html);
                async move {
                    let rest: String = params.get("rest")?;
                    match is_public(&rest) {
                        true => {
                            let folder = html.parent().map(PathBuf::from).unwrap_or_default();
                            let folder = match folder.as_os_str().is_empty() {
                                true => PathBuf::from("."),
                                false => folder,
                            };
                            send_from_directory(folder, &rest).await
                        }
                        false => page(&html).await,
                    }
                }
            },
        )
}

fn is_public(path: &str) -> bool {
    let known = path
        .rsplit_once('.')
        .is_some_and(|(_, end)| PUBLIC.contains(&end));
    known && !path.split('/').any(|part| part.starts_with('.'))
}

/// There is nothing secret in it: the data only comes after logging in.
async fn page(html: &PathBuf) -> Reply {
    let shown = html.display();
    let text = tokio::fs::read_to_string(html).await.map_err(|e| {
        HttpError::internal(format!(
            "the admin panel can't read its page {shown} ({e}): build the frontend first"
        ))
    })?;
    Ok(Html(text)
        .into_response()
        .header(header::CACHE_CONTROL, "no-cache"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_built_files_are_public() {
        for ok in ["assets/admin-x1.js", "main.css", "logo.svg"] {
            assert!(is_public(ok), "{ok}");
        }
        for no in [
            "tasks/",
            "tasks/edit",
            ".env",
            "package.json",
            ".git/x.js",
            "a/.b/c.css",
        ] {
            assert!(!is_public(no), "{no}");
        }
    }
}
