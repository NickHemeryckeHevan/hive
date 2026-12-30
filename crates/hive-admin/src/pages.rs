//! The static front: pages made on the server, which work without JavaScript.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use hive_core::{
    Blueprint, FromRequest, Html, HttpError, IntoResponse, Method, OrAbort, PathParams, Redirect,
    Reply, Request, Response, StatusCode, header, request,
};
use hive_session::session;
use minijinja::{AutoEscape, Environment, Value as Template, context};
use serde::Serialize;

use crate::Model;
use crate::auth::Person;
use crate::cells::{CellView, icons};
use crate::front::take_problem;
use crate::model::Item;
use crate::panel::{
    Form, Pairs, Panel, PersonView, PluginView, Saved, check_origin, first, ids_of, query, writable,
};
use crate::registry::Change;
use crate::undo::Notice;

const NOTICE: &str = "_admin_notice";
const CSS: &str = concat!(
    include_str!("../web/core/admin.css"),
    include_str!("../web/core/cells.css")
);
const JS: &str = include_str!("../templates/admin.js");

/// The panel and the templates to draw it with.
pub(crate) struct Pages {
    panel: Arc<Panel>,
    templates: Environment<'static>,
}

/// A group of links in the menu, and whether a line goes above it.
#[derive(Serialize)]
struct Menu<'a> {
    #[serde(flatten)]
    cell: &'a CellView,
    active: bool,
    first: bool,
}

impl Pages {
    pub fn new(panel: Arc<Panel>) -> Result<Self, String> {
        let mut templates = Environment::new();
        templates.set_auto_escape_callback(|_| AutoEscape::Html);
        let icons = icons();
        templates.add_function("icon", move |name: &str| icon(&icons, name));
        for (name, source) in [
            ("base.html", include_str!("../templates/base.html")),
            ("shell.html", include_str!("../templates/shell.html")),
            ("fields.html", include_str!("../templates/fields.html")),
            ("login.html", include_str!("../templates/login.html")),
            ("home.html", include_str!("../templates/home.html")),
            ("list.html", include_str!("../templates/list.html")),
            ("form.html", include_str!("../templates/form.html")),
            ("delete.html", include_str!("../templates/delete.html")),
            ("plugins.html", include_str!("../templates/plugins.html")),
            ("plugin.html", include_str!("../templates/plugin.html")),
            ("person.html", include_str!("../templates/person.html")),
            ("screen.html", include_str!("../templates/screen.html")),
            ("account.html", include_str!("../templates/account.html")),
            ("error.html", include_str!("../templates/error.html")),
        ] {
            templates
                .add_template(name, source)
                .map_err(|e| format!("admin template: {e}"))?;
        }
        Ok(Self { panel, templates })
    }

    /// Draw a page. `view` is what it shows; the menu is added for someone who is logged in.
    async fn render(&self, name: &str, who: Option<&Person>, view: impl Serialize) -> Reply {
        let panel = &self.panel;
        let notice: Option<Notice> = session().get(NOTICE);
        if notice.is_some() {
            session().remove(NOTICE);
        }
        let home = match who {
            Some(who) => Some(panel.home(who).await),
            None => None,
        };
        let path = request().path().to_string();
        let mut group = None;
        let menu: Vec<Menu> = home
            .iter()
            .flat_map(|home| &home.cells)
            .map(|cell| Menu {
                active: path.starts_with(&cell.url),
                first: group.replace((cell.tone, &cell.group)) != Some((cell.tone, &cell.group)),
                cell,
            })
            .collect();
        let shared = context! {
            panel => panel.title,
            base => panel.url,
            home,
            menu,
            who,
            can_log_out => panel.auth.login_url().is_none(),
            notice,
        };
        let html = self
            .templates
            .get_template(name)
            .and_then(|t| t.render(context! { ..Template::from_serialize(view), ..shared }))
            .map_err(|e| HttpError::internal(format!("admin page {name}: {e:#}")))?;
        Ok(Html(html).into_response())
    }

    /// The visitor, or the answer for someone who may not be here.
    ///
    /// Every page but the login page starts with this. It is not left to a hook, so nothing
    /// registered elsewhere can get between.
    async fn enter(&self) -> Result<Person, Response> {
        let panel = &self.panel;
        match panel.enter().await {
            Ok(Some(who)) => return Ok(who),
            Ok(None) => {}
            Err(err) => return Err(err.into_response()),
        }
        let req = request();
        let login = match panel.auth.login_url() {
            Some(url) => url.to_string(),
            None => format!("{}/login", panel.url),
        };
        let here = match (&req.method, req.uri.path_and_query()) {
            (&Method::GET, Some(here)) => here.as_str().to_string(),
            _ => format!("{}/", panel.url),
        };
        let joined = if login.contains('?') { '&' } else { '?' };
        let to = format!("{login}{joined}{}", query(&[("next", &here)]));
        Err(Redirect::see_other(to).into_response())
    }

    /// Go to a page that shows `notice` at the top.
    fn done(&self, notice: impl Into<Notice>, to: String) -> Reply {
        session().set(NOTICE, notice.into())?;
        Ok(Redirect::see_other(to).into_response())
    }

    async fn form(&self, who: &Person, form: Form) -> Reply {
        let failed = form.problem.is_some();
        let resp = self.render("form.html", Some(who), form).await?;
        Ok(match failed {
            true => resp.with_status(StatusCode::UNPROCESSABLE_ENTITY),
            false => resp,
        })
    }

    /// Show the form (`filled` is `None`) or save it. `item` is the one to change, or the start
    /// of a new one.
    async fn edit(
        &self,
        who: &Person,
        model: &Model,
        id: Option<&str>,
        item: Item,
        filled: Option<Pairs>,
    ) -> Reply {
        let Some(filled) = filled else {
            return self
                .form(who, self.panel.form(model, &item, id.is_none()))
                .await;
        };
        match self.panel.save(who, model, id, &item, &filled).await? {
            Saved::Again(form) => self.form(who, form).await,
            Saved::Done(notice) => {
                let list = self.panel.list_url(model);
                let another = first(&filled, "_another").is_some();
                self.done(notice, if another { format!("{list}add") } else { list })
            }
        }
    }

    /// Ask for confirmation, or delete (`confirmed`).
    async fn delete(&self, who: &Person, model: &Model, ids: &[&str], confirmed: bool) -> Reply {
        let doomed = self.panel.doomed(model, ids).await?;
        if doomed.items.is_empty() {
            let notice = match ids.is_empty() {
                true => "Tick the items to delete first.",
                false => "Those items no longer exist.",
            };
            return self.done(notice, doomed.list_url);
        }
        if !confirmed {
            return self.render("delete.html", Some(who), doomed).await;
        }
        let list_url = doomed.list_url.clone();
        let notice = self.panel.delete(who, model, doomed).await?;
        self.done(notice, list_url)
    }

    async fn login(&self, filled_in: Option<Pairs>) -> Reply {
        let panel = &self.panel;
        if let Some(url) = panel.auth.login_url() {
            return Ok(Redirect::see_other(url).into_response());
        }
        check_origin()?;
        let next = request()
            .arg("next")
            .filter(|next| panel.is_inside(next))
            .unwrap_or_else(|| format!("{}/", panel.url));
        let mut problem = take_problem();
        let mut status = StatusCode::OK;
        match &filled_in {
            None if panel.person_here().await.is_some() => {
                return Ok(Redirect::see_other(next).into_response());
            }
            None => {}
            Some(form) => {
                let name = first(form, "name").unwrap_or_default();
                let password = first(form, "password").unwrap_or_default();
                match panel.auth.log_in(name, password).await {
                    Ok(true) => return Ok(Redirect::see_other(next).into_response()),
                    Ok(false) => {
                        problem = Some("Wrong name or password.".to_string());
                        status = StatusCode::UNAUTHORIZED;
                    }
                    Err(err) if err.status.is_client_error() => {
                        problem = Some(err.message);
                        status = err.status;
                    }
                    Err(err) => return Err(err),
                }
            }
        }
        let name = filled_in.as_ref().and_then(|f| first(f, "name"));
        let page = self
            .render(
                "login.html",
                None,
                context! { problem, name, ways => panel.ways(), next => query(&[("next", &next)]) },
            )
            .await?;
        Ok(page.with_status(status))
    }

    /// Switch a plugin on or off (from the store or its own page), or save its settings.
    async fn change_plugin(&self, who: &Person, key: &str, form: &Pairs) -> Reply {
        let panel = &self.panel;
        let did = match (first(form, "_run"), first(form, "_try")) {
            (Some(job), _) => Some(panel.run_job(who, key, job).await),
            (_, Some(_)) => Some(panel.try_out(who, key).await),
            _ => None,
        };
        match did {
            Some(Ok(notice)) => return self.done(notice, panel.plugin_url(key)),
            // What didn't work is shown on the page of the plugin.
            Some(Err(err)) if err.status.is_client_error() => {
                let mut view = panel.plugin(who, key)?;
                view.problem = Some(err.message);
                return self.plugin(who, view).await;
            }
            Some(Err(err)) => return Err(err),
            None => {}
        }
        let put_back = first(form, "_put_back").map(str::to_string);
        let switch = first(form, "_on").map(|on| on == "true");
        let is_form = switch.is_none() && put_back.is_none();
        let settings = is_form.then(|| -> BTreeMap<String, String> {
            let filled = form.iter().filter(|(k, _)| !k.starts_with("_clear:"));
            filled.cloned().collect()
        });
        let clear = form
            .iter()
            .filter_map(|(k, _)| k.strip_prefix("_clear:"))
            .map(str::to_string);
        let change = Change {
            on: switch,
            settings,
            clear: clear.collect(),
            put_back,
        };
        match panel.change_plugin(who, key, change).await? {
            Saved::Done(notice) => self.done(
                notice,
                match first(form, "_from") {
                    Some("store") => panel.store_url(),
                    _ => panel.plugin_url(key),
                },
            ),
            Saved::Again(view) => self.plugin(who, view).await,
        }
    }

    /// Back to the store, with how it went.
    #[cfg(feature = "uploads")]
    async fn uploaded(&self, who: &Person, did: Result<String, HttpError>) -> Reply {
        match did {
            Ok(notice) => self.done(notice, self.panel.store_url()),
            Err(err) if err.status.is_client_error() => {
                let mut store = self.panel.store(who)?;
                store.problem = Some(err.message);
                let page = self.render("plugins.html", Some(who), store).await?;
                Ok(page.with_status(err.status))
            }
            Err(err) => Err(err),
        }
    }

    async fn plugin(&self, who: &Person, view: PluginView) -> Reply {
        let failed = view.problem.is_some();
        let store_url = self.panel.store_url();
        let view = context! { plugin => view, store_url };
        let resp = self.render("plugin.html", Some(who), view).await?;
        Ok(match failed {
            true => resp.with_status(StatusCode::UNPROCESSABLE_ENTITY),
            false => resp,
        })
    }

    /// Look for a person, or erase what was found.
    async fn person(&self, who: &Person, form: Option<Pairs>) -> Reply {
        let panel = &self.panel;
        panel.needs_full(who)?;
        let form = form.unwrap_or_default();
        let email = first(&form, "email");
        let (mut result, mut problem) = (None::<PersonView>, None);
        if let Some(email) = email {
            let tried = match first(&form, "_erase") {
                Some(_) => match panel.erase_person(who, email).await {
                    Ok(notice) => return self.done(notice, format!("{}/_person", panel.url)),
                    Err(err) => Err(err),
                },
                None => panel.person(who, email).await,
            };
            match tried {
                Ok(found) => result = Some(found),
                Err(err) if err.status.is_client_error() => problem = Some(err.message),
                Err(err) => return Err(err),
            }
        }
        let view = context! { email, result, problem, store_url => panel.store_url() };
        self.render("person.html", Some(who), view).await
    }

    async fn error(&self, err: HttpError, who: Option<&Person>) -> Reply {
        let debug = request().config().debug();
        let page = context! {
            status => err.status.as_u16(),
            message => err.message,
            detail => err.detail().filter(|_| debug),
        };
        let mut resp = self
            .render("error.html", who, page)
            .await?
            .with_status(err.status);
        for (name, value) in &err.headers {
            resp.headers_mut().insert(name, value.clone());
        }
        Ok(resp)
    }
}

/// `{{ icon("cart") }}`
fn icon(icons: &BTreeMap<String, String>, name: &str) -> Template {
    let path = icons.get(name).map(String::as_str).unwrap_or_default();
    Template::from_safe_string(format!(
        r#"<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="{path}"/></svg>"#
    ))
}

/// Let someone in or not, then show a page. Errors become a page of the panel.
async fn inside<F, Fut>(pages: Arc<Pages>, page: F) -> Reply
where
    F: FnOnce(Arc<Pages>, Person) -> Fut,
    Fut: Future<Output = Reply>,
{
    let who = match pages.enter().await {
        Ok(who) => who,
        Err(answer) => return Ok(answer),
    };
    match page(Arc::clone(&pages), who.clone()).await {
        // Server errors go through Hive, which logs them.
        Err(err) if err.status.is_client_error() => pages.error(err, Some(&who)).await,
        other => other,
    }
}

async fn read_form(req: Request) -> Result<Option<Pairs>, HttpError> {
    if req.method() != Method::POST {
        return Ok(None);
    }
    hive_core::Form::<Pairs>::from_request(req)
        .await
        .map(|form| Some(form.0))
}

/// Text that is part of the program.
fn asset(text: &'static str, kind: &'static str) -> Response {
    Response::new(text)
        .header(header::CONTENT_TYPE, kind)
        .header(header::CACHE_CONTROL, "public, max-age=300")
}

pub(crate) fn css() -> Response {
    asset(CSS, "text/css; charset=utf-8")
}

pub(crate) fn add_routes(blueprint: Blueprint, panel: &Arc<Panel>) -> Result<Blueprint, String> {
    let pages = Arc::new(Pages::new(Arc::clone(panel))?);
    /// A page that only people of the panel can open.
    macro_rules! page {
        ($bp:expr, $rule:literal, [$($method:ident),+], $name:literal,
         |$pages:ident, $who:ident, $params:ident, $req:ident| $body:expr) => {{
            let shared = Arc::clone(&pages);
            $bp.add_route(
                $rule,
                vec![$(Method::$method),+],
                $name,
                move |$params: PathParams, $req: Request| {
                    inside(Arc::clone(&shared), |$pages, $who| async move { $body })
                },
            )
        }};
    }

    let (login, error) = (Arc::clone(&pages), Arc::clone(&pages));
    let get_post = vec![Method::GET, Method::POST];
    let bp = blueprint
        .add_route("/admin.css", vec![Method::GET], "css", || async { css() })
        .add_route("/admin.js", vec![Method::GET], "js", || async {
            asset(JS, "text/javascript; charset=utf-8")
        })
        .add_route("/login", get_post, "login", move |req: Request| {
            let pages = Arc::clone(&login);
            async move {
                let form = read_form(req).await?;
                pages.login(form).await
            }
        })
        .error_handler(0, move |_ctx, err| {
            let pages = Arc::clone(&error);
            async move {
                let plain = err.clone();
                let page = pages.error(err, None).await;
                page.unwrap_or_else(|_| plain.into_response())
            }
        });
    let bp = page!(bp, "/", [GET], "home", |pages, who, _p, _r| {
        pages.render("home.html", Some(&who), ()).await
    });
    let bp = page!(bp, "/logout", [POST], "logout", |pages, _w, _p, _r| {
        pages.panel.auth.log_out();
        Ok(Redirect::see_other(format!("{}/login", pages.panel.url)).into_response())
    });
    // No model can have an address that starts with `_`.
    let bp = page!(bp, "/_account", [GET], "account", |pages, who, _p, _r| {
        let view = context! { about => pages.panel.about_account(&who) };
        pages.render("account.html", Some(&who), view).await
    });
    let bp = page!(bp, "/_undo/<id>", [POST], "undo", |pages, who, p, _r| {
        let id: String = p.get("id")?;
        let (notice, list) = pages.panel.undo(&who.name, &id).await?;
        pages.done(notice, list)
    });
    let bp = page!(bp, "/_plugins/", [GET], "plugins", |pages, who, _p, _r| {
        let store = pages.panel.store(&who)?;
        pages.render("plugins.html", Some(&who), store).await
    });
    #[cfg(feature = "uploads")]
    let bp = page!(
        bp,
        "/_plugins/_upload",
        [POST],
        "upload",
        |pages, who, _p, req| {
            pages.panel.needs_full(&who)?;
            let files = hive_core::Files::from_request(req).await?;
            let file = files.get("file").map(|f| f.bytes().clone());
            let did = pages.panel.upload(&who.name, file.unwrap_or_default());
            pages.uploaded(&who, did.await).await
        }
    );
    #[cfg(feature = "uploads")]
    let bp = page!(
        bp,
        "/_plugins/_upload/<id>",
        [POST],
        "upload_answer",
        |pages, who, p, req| {
            let panel = &pages.panel;
            panel.needs_full(&who)?;
            let id: String = p.get("id")?;
            let form = read_form(req).await?.unwrap_or_default();
            if first(&form, "yes") == Some("true") {
                return match panel.approve(&who.name, &id).await {
                    Ok((notice, key)) => pages.done(notice, panel.plugin_url(&key)),
                    Err(err) => pages.uploaded(&who, Err(err)).await,
                };
            }
            pages
                .uploaded(&who, panel.refuse(&who.name, &id).await)
                .await
        }
    );
    #[cfg(feature = "uploads")]
    let bp = page!(
        bp,
        "/_plugins/<key>/_remove",
        [POST],
        "remove",
        |pages, who, p, _r| {
            pages.panel.needs_full(&who)?;
            let key: String = p.get("key")?;
            let did = pages.panel.remove(&who.name, &key).await;
            pages.uploaded(&who, did).await
        }
    );
    let bp = page!(
        bp,
        "/_plugins/<key>",
        [GET, POST],
        "plugin",
        |pages, who, p, req| {
            let key: String = p.get("key")?;
            let view = pages.panel.plugin(&who, &key)?;
            match read_form(req).await? {
                None => pages.plugin(&who, view).await,
                Some(form) => pages.change_plugin(&who, &key, &form).await,
            }
        }
    );
    let bp = page!(
        bp,
        "/_person",
        [GET, POST],
        "person",
        |pages, who, _p, req| {
            let form = read_form(req).await?;
            pages.person(&who, form).await
        }
    );
    let bp = page!(
        bp,
        "/_screen/<key>",
        [GET],
        "screen",
        |pages, who, p, _r| {
            let key: String = p.get("key")?;
            let screen = pages.panel.screen(&key).await?;
            pages.render("screen.html", Some(&who), screen).await
        }
    );
    let bp = page!(bp, "/<model>/", [GET], "list", |pages, who, p, _r| {
        let model = pages.panel.model(&p)?;
        let args: Pairs = request().args()?;
        let list = pages.panel.list(model, &args).await?;
        pages.render("list.html", Some(&who), list).await
    });
    let bp = page!(
        bp,
        "/<model>/add",
        [GET, POST],
        "add",
        |pages, who, p, req| {
            let model = pages.panel.model(&p)?;
            let item = pages.panel.item(model, None).await?;
            let form = read_form(req).await?;
            pages.edit(&who, model, None, item, form).await
        }
    );
    let bp = page!(
        bp,
        "/<model>/edit",
        [GET, POST],
        "edit",
        |pages, who, p, req| {
            let model = pages.panel.model(&p)?;
            let id = request().arg("id").or_404()?;
            let form = read_form(req).await?;
            let item = pages.panel.item(model, Some(&id)).await?;
            pages.edit(&who, model, Some(&id), item, form).await
        }
    );
    let bp = page!(
        bp,
        "/<model>/delete",
        [GET, POST],
        "delete",
        |pages, who, p, req| {
            let model = pages.panel.model(&p)?;
            writable(model)?;
            let form = read_form(req).await?;
            let confirmed = form.is_some();
            let pairs: Pairs = match form {
                Some(form) => form,
                None => request().args()?,
            };
            pages.delete(&who, model, &ids_of(&pairs), confirmed).await
        }
    );
    Ok(bp)
}
