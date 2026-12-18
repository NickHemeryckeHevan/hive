//! The pages of the panel.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use hive_core::{
    Blueprint, FromRequest, Html, HttpError, IntoResponse, Method, OrAbort, PathParams, Redirect,
    Reply, Request, Response, StatusCode, abort, header, is_cross_origin, request,
};
use hive_session::session;
use minijinja::{AutoEscape, Environment, Value as Template, context};
use serde::Serialize;

use crate::Model;
use crate::auth::Auth;
use crate::model::{Field, Item, Kind, text_of};
use crate::store::{ListQuery, empty_id};

const NOTICE: &str = "_admin_notice";
const CSS: &str = include_str!("../templates/admin.css");

/// Fields of a submitted form or a query, in order; names can repeat.
type Pairs = Vec<(String, String)>;

pub(crate) struct Panel {
    title: String,
    url: String,
    per_page: usize,
    models: Vec<Model>,
    auth: Auth,
    templates: Environment<'static>,
}

/// One link above a list, such as "open" in "Status: All · open · done".
#[derive(Serialize)]
struct Link {
    label: String,
    url: String,
    active: bool,
}

#[derive(Serialize)]
struct Input<'a> {
    field: &'a Field,
    kind: &'static str,
    choices: &'a [String],
    value: String,
    editable: bool,
    error: Option<String>,
}

impl Panel {
    pub fn new(
        title: String,
        url: String,
        per_page: usize,
        models: Vec<Model>,
        auth: Auth,
    ) -> Result<Self, String> {
        let mut templates = Environment::new();
        templates.set_auto_escape_callback(|_| AutoEscape::Html);
        for (name, source) in [
            ("base.html", include_str!("../templates/base.html")),
            ("login.html", include_str!("../templates/login.html")),
            ("home.html", include_str!("../templates/home.html")),
            ("list.html", include_str!("../templates/list.html")),
            ("form.html", include_str!("../templates/form.html")),
            ("delete.html", include_str!("../templates/delete.html")),
            ("error.html", include_str!("../templates/error.html")),
        ] {
            templates
                .add_template(name, source)
                .map_err(|e| format!("admin template: {e}"))?;
        }
        Ok(Self {
            title,
            url,
            per_page,
            models,
            auth,
            templates,
        })
    }

    fn render(&self, name: &str, who: Option<&str>, page: Template) -> Reply {
        let nav: Vec<Link> = self
            .models
            .iter()
            .map(|m| Link {
                label: m.meta.plural.clone(),
                url: self.list_url(m),
                active: request().path().starts_with(&self.list_url(m)),
            })
            .collect();
        let notice: Option<String> = session().get(NOTICE);
        if notice.is_some() {
            session().remove(NOTICE);
        }
        let shared = context! {
            panel => self.title,
            base => self.url,
            nav => who.map(|_| nav),
            who,
            can_log_out => self.auth.login_url().is_none(),
            notice,
        };
        let html = self
            .templates
            .get_template(name)
            .and_then(|t| t.render(context! { ..page, ..shared }))
            .map_err(|e| HttpError::internal(format!("admin page {name}: {e:#}")))?;
        Ok(Html(html).into_response())
    }

    fn list_url(&self, model: &Model) -> String {
        format!("{}/{}/", self.url, model.slug)
    }

    fn item_url(&self, model: &Model, page: &str, id: &str) -> String {
        format!("{}{page}?{}", self.list_url(model), query(&[("id", id)]))
    }

    fn model(&self, params: &PathParams) -> Result<&Model, HttpError> {
        let slug: String = params.get("model")?;
        self.models.iter().find(|m| m.slug == slug).or_404()
    }

    /// The visitor's name, or the answer for someone who may not be here.
    ///
    /// Every page but the login page starts with this. It is not left to a hook, so nothing
    /// registered elsewhere can get between.
    async fn enter(&self) -> Result<String, Response> {
        let req = request();
        // Also when the app switched off the protection that comes with sessions.
        check_origin().map_err(HttpError::into_response)?;
        if let Some(name) = self.auth.who().await {
            return Ok(name);
        }
        let login = match self.auth.login_url() {
            Some(url) => url.to_string(),
            None => format!("{}/login", self.url),
        };
        let here = match (&req.method, req.uri.path_and_query()) {
            (&Method::GET, Some(here)) => here.as_str().to_string(),
            _ => format!("{}/", self.url),
        };
        let joined = if login.contains('?') { '&' } else { '?' };
        let to = format!("{login}{joined}{}", query(&[("next", &here)]));
        Err(Redirect::see_other(to).into_response())
    }

    // --- pages ---

    async fn home(&self, who: &str) -> Reply {
        let mut rows = Vec::new();
        for model in &self.models {
            let first = ListQuery {
                page: 1,
                per_page: 1,
                ..ListQuery::default()
            };
            // One broken table must not take the whole page down.
            let count = match model.store.list(&first).await {
                Ok(page) => Some(page.total),
                Err(err) => {
                    tracing::error!("admin can't count {}: {err}", model.meta.plural);
                    None
                }
            };
            rows.push(context! {
                name => model.meta.plural,
                url => self.list_url(model),
                readonly => model.meta.readonly,
                count,
            });
        }
        self.render("home.html", Some(who), context! { rows })
    }

    async fn list(&self, who: &str, model: &Model) -> Reply {
        let args: Pairs = request().args()?;
        let arg = |name: &str| first(&args, name).filter(|v| !v.trim().is_empty());
        // Long texts would drown the table; they can be searched and opened.
        let fields: Vec<&Field> = model
            .meta
            .shown()
            .filter(|f| f.kind != Kind::LongText)
            .collect();
        let link = model.meta.title_field().unwrap_or(model.meta.id());

        let sort = arg("sort").and_then(|s| {
            let (name, descending) = match s.strip_prefix('-') {
                Some(name) => (name, true),
                None => (s, false),
            };
            let known = fields.iter().any(|f| f.name == name);
            known.then(|| (name.to_string(), descending))
        });
        let wanted = ListQuery {
            search: arg("q").map(|q| q.trim().to_string()),
            sort,
            filters: fields
                .iter()
                .filter(|f| !filter_options(f).is_empty())
                .filter_map(|f| Some((f.name.clone(), arg(&filter_name(f))?.to_string())))
                .collect(),
            page: arg("page").and_then(|p| p.parse().ok()).unwrap_or(1).max(1),
            per_page: self.per_page,
        };
        let found = model.store.list(&wanted).await?;
        let pages = found.total.div_ceil(self.per_page).max(1);

        // The same list with one thing changed; going to another page keeps the rest.
        let with = |name: &str, value: Option<&str>| {
            let mut pairs: Vec<(&str, &str)> = args
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .filter(|(k, v)| *k != name && *k != "page" && !v.is_empty())
                .collect();
            pairs.extend(value.map(|v| (name, v)));
            format!("?{}", query(&pairs))
        };
        let columns: Vec<Template> = fields
            .iter()
            .map(|f| {
                let current = wanted.sort.as_ref().filter(|(name, _)| *name == f.name);
                let next = match current {
                    Some((_, false)) => format!("-{}", f.name),
                    _ => f.name.clone(),
                };
                context! {
                    label => f.label,
                    url => with("sort", Some(&next)),
                    sorted => current.map(|(_, down)| if *down { "descending" } else { "ascending" }),
                    number => matches!(f.kind, Kind::Integer | Kind::Float),
                }
            })
            .collect();
        let filters: Vec<Template> = fields
            .iter()
            .map(|f| (f, filter_options(f)))
            .filter(|(_, options)| !options.is_empty())
            .map(|(f, options)| {
                let name = filter_name(f);
                let current = arg(&name);
                let mut links = vec![Link {
                    label: "All".to_string(),
                    url: with(&name, None),
                    active: current.is_none(),
                }];
                links.extend(options.into_iter().map(|(value, label)| Link {
                    url: with(&name, Some(&value)),
                    active: current == Some(value.as_str()),
                    label,
                }));
                context! { label => f.label, links }
            })
            .collect();
        let rows: Vec<Template> = found
            .items
            .iter()
            .map(|item| {
                let id = model.meta.id_of(item);
                let cells: Vec<Template> = fields
                    .iter()
                    .map(|f| cell(f, item, f.name == link.name))
                    .collect();
                let title = model.meta.title_of(item);
                context! { url => self.item_url(model, "edit", &id), id, title, cells }
            })
            .collect();
        let page_url = |page: usize| with("page", Some(&page.to_string()));
        let hidden: Vec<&(String, String)> = args
            .iter()
            .filter(|(k, v)| k != "q" && k != "page" && !v.is_empty())
            .collect();

        self.render(
            "list.html",
            Some(who),
            context! {
                model => model.meta,
                columns, filters, rows, hidden,
                list_url => self.list_url(model),
                total => found.total,
                search => wanted.search,
                narrowed => wanted.search.is_some() || !wanted.filters.is_empty(),
                page => wanted.page,
                pages,
                previous => (wanted.page > 1).then(|| page_url(wanted.page.min(pages + 1) - 1)),
                next => (wanted.page < pages).then(|| page_url(wanted.page + 1)),
            },
        )
    }

    /// The form of one item, as it is or as someone just filled it in.
    fn form(&self, who: &str, model: &Model, form: FormPage) -> Reply {
        let inputs: Vec<Input> = model
            .meta
            .shown()
            .filter(|f| !form.new || f.editable(true))
            .map(|field| Input {
                field,
                kind: match &field.kind {
                    Kind::Text => "text",
                    Kind::LongText => "long",
                    Kind::Integer | Kind::Float => "number",
                    Kind::Bool if field.nullable => "maybe",
                    Kind::Bool => "bool",
                    Kind::Date => "date",
                    Kind::DateTime => "datetime",
                    Kind::Choice(_) => "choice",
                    Kind::Other => "json",
                },
                choices: match &field.kind {
                    Kind::Choice(choices) => choices,
                    _ => &[],
                },
                value: match form.filled_in {
                    Some(filled) if field.editable(form.new) => match first(filled, &field.name) {
                        Some(_) if field.kind == Kind::Bool && !field.nullable => "true".into(),
                        other => other.unwrap_or_default().to_string(),
                    },
                    _ => field.input_text(form.item.get(&field.key)),
                },
                editable: field.editable(form.new) && !model.meta.readonly,
                error: form.errors.get(&field.name).cloned(),
            })
            .collect();
        let id = model.meta.id_of(form.item);
        let failed = form.problem.is_some() || !form.errors.is_empty();
        let mut resp = self.render(
            "form.html",
            Some(who),
            context! {
                model => model.meta,
                inputs,
                new => form.new,
                title => (!form.new).then(|| model.meta.title_of(form.item)),
                problem => form.problem,
                failed,
                list_url => self.list_url(model),
                delete_url => self.item_url(model, "delete", &id),
            },
        )?;
        if failed {
            *resp.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        }
        Ok(resp)
    }

    /// Show the form (`filled_in` is `None`) or save it. `item` is the one to change, or the
    /// start of a new one.
    async fn edit(
        &self,
        who: &str,
        model: &Model,
        id: Option<&str>,
        item: Item,
        filled_in: Option<Pairs>,
    ) -> Reply {
        let mut page = FormPage {
            new: id.is_none(),
            item: &item,
            filled_in: filled_in.as_ref(),
            errors: HashMap::new(),
            problem: None,
        };
        let Some(filled) = &filled_in else {
            return self.form(who, model, page);
        };
        writable(model)?;

        let mut changed = item.clone();
        for field in model.meta.fields.iter().filter(|f| f.editable(page.new)) {
            let before = item.get(&field.key).filter(|_| !page.new);
            match field.parse(first(filled, &field.name), before) {
                Ok(value) => {
                    changed.insert(field.key.clone(), value);
                }
                Err(message) => {
                    page.errors.insert(field.name.clone(), message);
                }
            }
        }
        if !page.errors.is_empty() {
            return self.form(who, model, page);
        }

        let title = model.meta.title_of(&changed);
        let saved = match id {
            Some(id) => model.store.update(id, changed).await,
            None => model.store.create(changed).await,
        };
        if let Err(err) = saved {
            if !err.status.is_client_error() {
                return Err(err);
            }
            page.problem = Some(err.message);
            return self.form(who, model, page);
        }

        let what = if id.is_some() { "changed" } else { "added" };
        tracing::info!("admin {who} {what} {} {title:?} {id:?}", model.meta.name);
        let shown = match model
            .meta
            .fields
            .iter()
            .any(|f| f.title || f.kind == Kind::Text)
        {
            true => format!("{} “{title}” was {what}.", model.meta.name),
            false => format!("{} was {what}.", model.meta.name),
        };
        session().set(NOTICE, shown)?;
        let again = first(filled, "_another").is_some();
        let to = match again {
            true => format!("{}add", self.list_url(model)),
            false => self.list_url(model),
        };
        Ok(Redirect::see_other(to).into_response())
    }

    /// Ask for confirmation, or delete (`confirmed`).
    async fn delete(&self, who: &str, model: &Model, ids: &[&str], confirmed: bool) -> Reply {
        writable(model)?;
        let mut items = Vec::new();
        for id in ids {
            if let Some(item) = model.store.get(id).await? {
                items.push((*id, model.meta.title_of(&item)));
            }
        }
        if items.is_empty() {
            let notice = match ids.is_empty() {
                true => "Tick the items to delete first.",
                false => "Those items no longer exist.",
            };
            session().set(NOTICE, notice)?;
            return Ok(Redirect::see_other(self.list_url(model)).into_response());
        }
        if !confirmed {
            let items: Vec<Template> = items
                .iter()
                .map(|(id, title)| context! { id, title })
                .collect();
            let page = context! { model => model.meta, items, list_url => self.list_url(model) };
            return self.render("delete.html", Some(who), page);
        }
        for (id, title) in &items {
            model.store.delete(id).await?;
            tracing::info!("admin {who} deleted {} {title:?} {id:?}", model.meta.name);
        }
        let notice = match items.as_slice() {
            [(_, title)] => format!("{} “{title}” was deleted.", model.meta.name),
            many => format!(
                "{} {} were deleted.",
                many.len(),
                model.meta.plural.to_lowercase()
            ),
        };
        session().set(NOTICE, notice)?;
        Ok(Redirect::see_other(self.list_url(model)).into_response())
    }

    async fn login(&self, filled_in: Option<Pairs>) -> Reply {
        if let Some(url) = self.auth.login_url() {
            return Ok(Redirect::see_other(url).into_response());
        }
        check_origin()?;
        let next = request()
            .arg("next")
            .filter(|next| self.is_inside(next))
            .unwrap_or_else(|| format!("{}/", self.url));
        let mut problem = None;
        let mut status = StatusCode::OK;
        match &filled_in {
            None if self.auth.who().await.is_some() => {
                return Ok(Redirect::see_other(next).into_response());
            }
            None => {}
            Some(form) => {
                let name = first(form, "name").unwrap_or_default();
                let password = first(form, "password").unwrap_or_default();
                match self.auth.log_in(name, password).await {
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
        let page = self.render("login.html", None, context! { problem, name })?;
        Ok(page.with_status(status))
    }

    /// Whether an address to go to after logging in is a page of the panel, not another site.
    fn is_inside(&self, next: &str) -> bool {
        next.strip_prefix(&self.url)
            .is_some_and(|rest| rest.starts_with('/') && !rest.contains(['\\', '\n', '\r']))
    }

    fn error(&self, err: HttpError, who: Option<&str>) -> Reply {
        let debug = request().config().debug();
        let page = context! {
            status => err.status.as_u16(),
            message => err.message,
            detail => err.detail().filter(|_| debug),
        };
        let mut resp = self
            .render("error.html", who, page)?
            .with_status(err.status);
        for (name, value) in &err.headers {
            resp.headers_mut().insert(name, value.clone());
        }
        Ok(resp)
    }
}

struct FormPage<'a> {
    new: bool,
    item: &'a Item,
    filled_in: Option<&'a Pairs>,
    errors: HashMap<String, String>,
    problem: Option<String>,
}

fn writable(model: &Model) -> Result<(), HttpError> {
    match model.meta.readonly {
        true => Err(abort(
            403,
            format!("{} can only be looked at.", model.meta.plural),
        )),
        false => Ok(()),
    }
}

fn check_origin() -> Result<(), HttpError> {
    let req = request();
    let reads = matches!(req.method, Method::GET | Method::HEAD);
    if !reads && is_cross_origin(&req.headers, req.host(), &req.config().trusted_origins()) {
        return Err(abort(403, "requests from another site are not allowed"));
    }
    Ok(())
}

/// Name of a filter in the address, kept apart from `q`, `sort` and `page`.
fn filter_name(field: &Field) -> String {
    format!("is-{}", field.name)
}

/// Values to filter a list on, with their labels. Empty: no filter for this field.
fn filter_options(field: &Field) -> Vec<(String, String)> {
    match &field.kind {
        Kind::Bool => vec![
            ("true".to_string(), "Yes".to_string()),
            ("false".to_string(), "No".to_string()),
        ],
        Kind::Choice(choices) => choices.iter().map(|c| (c.clone(), c.clone())).collect(),
        _ => Vec::new(),
    }
}

/// One value in the list, kept short.
fn cell(field: &Field, item: &Item, link: bool) -> Template {
    const MAX: usize = 80;
    let value = item.get(&field.key);
    let mut text = match value {
        Some(serde_json::Value::Bool(yes)) => if *yes { "Yes" } else { "No" }.to_string(),
        Some(serde_json::Value::Array(_) | serde_json::Value::Object(_)) => {
            value.map(|v| v.to_string()).unwrap_or_default()
        }
        Some(value) => text_of(value),
        None => String::new(),
    };
    if field.kind == Kind::DateTime {
        text = text.chars().take(16).collect::<String>().replace('T', " ");
    }
    if text.chars().count() > MAX {
        text = text.chars().take(MAX).collect::<String>() + "…";
    }
    context! {
        text,
        link,
        number => matches!(field.kind, Kind::Integer | Kind::Float),
        yes => value == Some(&serde_json::Value::Bool(true)),
        bool => field.kind == Kind::Bool && !text.is_empty(),
    }
}

fn first<'a>(pairs: &'a Pairs, name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn query(pairs: &[(&str, &str)]) -> String {
    serde_urlencoded::to_string(pairs).unwrap_or_default()
}

/// Let someone in or not, then show a page. Errors become a page of the panel.
async fn inside<F, Fut>(panel: Arc<Panel>, page: F) -> Reply
where
    F: FnOnce(Arc<Panel>, String) -> Fut,
    Fut: Future<Output = Reply>,
{
    let who = match panel.enter().await {
        Ok(who) => who,
        Err(answer) => return Ok(answer),
    };
    match page(Arc::clone(&panel), who.clone()).await {
        // Server errors go through Hive, which logs them.
        Err(err) if err.status.is_client_error() => panel.error(err, Some(&who)),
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

pub(crate) fn blueprint(panel: Arc<Panel>) -> Blueprint {
    let get = || vec![Method::GET];
    let get_post = || vec![Method::GET, Method::POST];
    let url = panel.url.clone();
    let (home, login, logout, list) = (panel.clone(), panel.clone(), panel.clone(), panel.clone());
    let (add, edit, delete, error) = (panel.clone(), panel.clone(), panel.clone(), panel);

    Blueprint::new("hive_admin")
        .url_prefix(url)
        .add_route("/admin.css", get(), "css", || async {
            Response::new(CSS)
                .header(header::CONTENT_TYPE, "text/css; charset=utf-8")
                .header(header::CACHE_CONTROL, "public, max-age=300")
        })
        .add_route("/", get(), "home", move || {
            let panel = home.clone();
            inside(panel, |panel, who| async move { panel.home(&who).await })
        })
        .add_route("/login", get_post(), "login", move |req: Request| {
            let panel = login.clone();
            async move {
                let form = read_form(req).await?;
                panel.login(form).await
            }
        })
        .add_route("/logout", vec![Method::POST], "logout", move || {
            let panel = logout.clone();
            inside(panel, |panel, _| async move {
                panel.auth.log_out();
                Ok(Redirect::see_other(format!("{}/login", panel.url)).into_response())
            })
        })
        .add_route("/<model>/", get(), "list", move |params: PathParams| {
            let panel = list.clone();
            inside(panel, |panel, who| async move {
                let model = panel.model(&params)?;
                panel.list(&who, model).await
            })
        })
        .add_route(
            "/<model>/add",
            get_post(),
            "add",
            move |params: PathParams, req: Request| {
                let panel = add.clone();
                inside(panel, |panel, who| async move {
                    let model = panel.model(&params)?;
                    writable(model)?;
                    let form = read_form(req).await?;
                    let mut item = Item::new();
                    if !model.meta.id().manual {
                        item.insert(model.meta.id().key.clone(), empty_id(&model.meta));
                    }
                    panel.edit(&who, model, None, item, form).await
                })
            },
        )
        .add_route(
            "/<model>/edit",
            get_post(),
            "edit",
            move |params: PathParams, req: Request| {
                let panel = edit.clone();
                inside(panel, |panel, who| async move {
                    let model = panel.model(&params)?;
                    let id = request().arg("id").or_404()?;
                    let form = read_form(req).await?;
                    let item = model.store.get(&id).await?.or_404()?;
                    panel.edit(&who, model, Some(&id), item, form).await
                })
            },
        )
        .add_route(
            "/<model>/delete",
            get_post(),
            "delete",
            move |params: PathParams, req: Request| {
                let panel = delete.clone();
                inside(panel, |panel, who| async move {
                    let model = panel.model(&params)?;
                    let form = read_form(req).await?;
                    let confirmed = form.is_some();
                    let pairs: Pairs = match form {
                        Some(form) => form,
                        None => request().args()?,
                    };
                    let ids: Vec<&str> = pairs
                        .iter()
                        .filter(|(k, _)| k == "id")
                        .map(|(_, v)| v.as_str())
                        .collect();
                    panel.delete(&who, model, &ids, confirmed).await
                })
            },
        )
        .error_handler(0, move |_ctx, err| {
            let panel = error.clone();
            async move {
                let plain = err.clone();
                panel
                    .error(err, None)
                    .unwrap_or_else(|_| plain.into_response())
            }
        })
        .after_request(|_ctx, resp| async move {
            let cached = resp.headers().contains_key(header::CACHE_CONTROL);
            let resp = resp
                .header(
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'self'; img-src 'self' data:; \
                     form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
                )
                .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                .header(header::X_FRAME_OPTIONS, "DENY")
                .header(header::REFERRER_POLICY, "same-origin");
            Ok(match cached {
                true => resp,
                false => resp.header(header::CACHE_CONTROL, "no-store"),
            })
        })
}
