//! The panel as JSON, for a front that runs in the browser.
//!
//! Everything has the same rules as the static pages: both use [`Panel`]. An error is
//! `{"error": "…", "status": 422, "fields": {"title": "Fill this in."}}`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use hive_core::{
    Blueprint, HttpError, IntoResponse, Method, OrAbort, PathParams, Reply, Request, Response,
    StatusCode, json, request,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::Model;
use crate::auth::Person;
use crate::front::take_problem;
use crate::model::{Item, Kind, text_of};
use crate::panel::{Input, Pairs, Panel, Saved, check_origin, ids_of};
use crate::registry::{Change, NOT_YET};
use crate::undo::Notice;

#[derive(Deserialize)]
struct LoginBody {
    name: String,
    password: String,
}

#[derive(Deserialize)]
struct ItemBody {
    values: Map<String, Value>,
}

#[derive(Deserialize)]
struct DeleteBody {
    ids: Vec<String>,
}

#[derive(Deserialize)]
struct PluginBody {
    on: Option<bool>,
    settings: Option<Map<String, Value>>,
    /// Secrets to remove.
    #[serde(default)]
    clear: Vec<String>,
    /// The id of earlier settings, to use those again.
    put_back: Option<String>,
}

#[derive(Deserialize)]
struct JobBody {
    job: String,
}

/// Whether an uploaded plugin may be installed.
#[cfg(feature = "uploads")]
#[derive(Deserialize)]
struct AnswerBody {
    yes: bool,
}

#[derive(Deserialize)]
struct PersonBody {
    email: String,
}

pub(crate) fn error(err: HttpError) -> Response {
    let debug = request().config().debug();
    let mut body = json!({ "error": err.message, "status": err.status.as_u16() });
    if !err.fields().is_empty() {
        let fields: BTreeMap<_, _> = err.fields().iter().cloned().collect();
        body["fields"] = json!(fields);
    }
    if let Some(detail) = err.detail().filter(|_| debug) {
        body["detail"] = detail.into();
    }
    let mut resp = body.into_response().with_status(err.status);
    for (name, value) in &err.headers {
        resp.headers_mut().insert(name, value.clone());
    }
    resp
}

/// A 422 with what is wrong with each field.
fn refused(problem: Option<String>, inputs: Vec<Input>) -> Response {
    let fields: BTreeMap<String, String> = inputs
        .into_iter()
        .filter_map(|i| Some((i.name, i.error?)))
        .collect();
    let problem = problem.unwrap_or_else(|| NOT_YET.to_string());
    json!({ "error": problem, "status": 422, "fields": fields })
        .into_response()
        .with_status(StatusCode::UNPROCESSABLE_ENTITY)
}

fn done(notice: impl Into<Notice>) -> Response {
    json!(notice.into()).into_response()
}

/// Let someone in or not, then answer. Every address but `me` and `login` starts with this.
pub(crate) async fn inside<F, Fut>(panel: Arc<Panel>, answer: F) -> Reply
where
    F: FnOnce(Arc<Panel>, Person) -> Fut,
    Fut: Future<Output = Reply>,
{
    let who = match panel.enter().await {
        Ok(Some(who)) => who,
        Ok(None) => return Ok(error(HttpError::unauthorized("Log in first."))),
        Err(err) => return Ok(error(err)),
    };
    or_json(answer(panel, who).await)
}

/// Server errors go through Hive, which logs them.
fn or_json(answer: Reply) -> Reply {
    match answer {
        Err(err) if err.status.is_client_error() => Ok(error(err)),
        other => other,
    }
}

/// Who is here. Not an error if nobody is: the front asks this first, also to show the login.
async fn me(panel: &Panel) -> Reply {
    let who = panel.person_here().await;
    let about = who.as_ref().map(|who| panel.about_account(who));
    Ok(json!({
        "title": panel.title,
        "url": panel.url,
        "user": who,
        "about": about,
        "login_url": panel.auth.login_url(),
        "can_log_out": panel.auth.login_url().is_none(),
        "ways": panel.ways(),
        "problem": take_problem(),
    })
    .into_response())
}

/// Turn JSON into what a form would send, so both are checked in the same way.
///
/// Of an item that exists, what is left out stays as it is.
fn as_form(model: &Model, body: ItemBody, item: &Item, new: bool) -> Pairs {
    let mut form = Pairs::new();
    for field in model.meta.fields.iter().filter(|f| f.editable(new)) {
        let text = match body.values.get(&field.name) {
            Some(value) => Some(text_of(value)),
            None if new => None,
            None => Some(field.input_text(item.get(&field.key))),
        };
        // An unticked box sends nothing.
        let ticks = field.kind == Kind::Bool && !field.nullable;
        let text = text.filter(|text| !ticks || text == "true");
        form.extend(text.map(|text| (field.name.clone(), text)));
    }
    form
}

pub(crate) fn add_routes(blueprint: Blueprint, panel: &Arc<Panel>) -> Blueprint {
    /// A route that only people of the panel can use.
    macro_rules! route {
        ($bp:expr, $rule:literal, [$($method:ident),+], $name:literal,
         |$panel:ident, $who:ident, $params:ident, $req:ident| $body:expr) => {{
            let shared = Arc::clone(panel);
            $bp.add_route(
                $rule,
                vec![$(Method::$method),+],
                $name,
                move |$params: PathParams, $req: Request| {
                    inside(Arc::clone(&shared), |$panel, $who| async move { $body })
                },
            )
        }};
    }

    let (who, login) = (Arc::clone(panel), Arc::clone(panel));
    let bp = blueprint
        .add_route("/api/me", vec![Method::GET], "api_me", move || {
            let panel = Arc::clone(&who);
            async move { me(&panel).await }
        })
        .add_route(
            "/api/login",
            vec![Method::POST],
            "api_login",
            move |req: Request| {
                let panel = Arc::clone(&login);
                async move { or_json(log_in(&panel, req).await) }
            },
        );
    let bp = route!(
        bp,
        "/api/logout",
        [POST],
        "api_logout",
        |panel, _w, _p, _r| {
            panel.auth.log_out();
            Ok(done("You are logged out.".to_string()))
        }
    );
    let bp = route!(
        bp,
        "/api/cells",
        [GET],
        "api_cells",
        |panel, who, _p, _r| Ok(json!(panel.home(&who).await).into_response())
    );
    let bp = route!(
        bp,
        "/api/models",
        [GET],
        "api_models",
        |panel, _w, _p, _r| Ok(json!({ "models": models(&panel) }).into_response())
    );
    // One model: the list, and a new item.
    let bp = route!(
        bp,
        "/api/models/<model>/items",
        [GET, POST],
        "api_items",
        |panel, who, p, req| {
            let model = panel.model(&p)?;
            if req.method() == Method::GET {
                let args: Pairs = request().args()?;
                return Ok(json!(panel.list(model, &args).await?).into_response());
            }
            save(&panel, &who, model, None, req).await
        }
    );
    let bp = route!(
        bp,
        "/api/models/<model>/new",
        [GET],
        "api_new",
        |panel, _w, p, _r| {
            let model = panel.model(&p)?;
            let item = panel.item(model, None).await?;
            Ok(json!(panel.form(model, &item, true)).into_response())
        }
    );
    // One item. Its id is behind the `?`, as it can hold any character.
    let bp = route!(
        bp,
        "/api/models/<model>/item",
        [GET, PUT, DELETE],
        "api_item",
        |panel, who, p, req| {
            let model = panel.model(&p)?;
            let id = request().arg("id").or_404()?;
            if req.method() == Method::PUT {
                return save(&panel, &who, model, Some(&id), req).await;
            }
            if req.method() == Method::DELETE {
                return delete(&panel, &who, model, &[&id]).await;
            }
            let item = panel.item(model, Some(&id)).await?;
            Ok(json!(panel.form(model, &item, false)).into_response())
        }
    );
    // Several items: see what would go, and let it go.
    let bp = route!(
        bp,
        "/api/models/<model>/delete",
        [GET, POST],
        "api_delete",
        |panel, who, p, req| {
            let model = panel.model(&p)?;
            if req.method() == Method::GET {
                let args: Pairs = request().args()?;
                return Ok(json!(panel.doomed(model, &ids_of(&args)).await?).into_response());
            }
            let body: DeleteBody = req.json().await?;
            let ids: Vec<&str> = body.ids.iter().map(String::as_str).collect();
            delete(&panel, &who, model, &ids).await
        }
    );
    let bp = route!(
        bp,
        "/api/undo/<id>",
        [POST],
        "api_undo",
        |panel, who, p, _r| {
            let id: String = p.get("id")?;
            let (notice, _) = panel.undo(&who.name, &id).await?;
            Ok(done(notice))
        }
    );
    let bp = route!(
        bp,
        "/api/plugins",
        [GET],
        "api_plugins",
        |panel, who, _p, _r| Ok(json!(panel.store(&who)?).into_response())
    );
    let bp = route!(
        bp,
        "/api/plugins/<key>",
        [GET, PUT, DELETE],
        "api_plugin",
        |panel, who, p, req| {
            let key: String = p.get("key")?;
            if req.method() == Method::DELETE {
                panel.needs_full(&who)?;
                #[cfg(feature = "uploads")]
                return panel.remove(&who.name, &key).await.map(done);
                #[cfg(not(feature = "uploads"))]
                return Err(HttpError::not_found("Not Found"));
            }
            if req.method() == Method::PUT {
                return change_plugin(&panel, &who, &key, req).await;
            }
            Ok(json!(panel.plugin(&who, &key)?).into_response())
        }
    );
    let bp = route!(
        bp,
        "/api/plugins/<key>/run",
        [POST],
        "api_plugin_run",
        |panel, who, p, req| {
            panel.needs_full(&who)?;
            let (key, body): (String, JobBody) = (p.get("key")?, req.json().await?);
            panel.run_job(&who, &key, &body.job).await.map(done)
        }
    );
    let bp = route!(
        bp,
        "/api/plugins/<key>/try",
        [POST],
        "api_plugin_try",
        |panel, who, p, _r| {
            let key: String = p.get("key")?;
            panel.try_out(&who, &key).await.map(done)
        }
    );
    // The file itself is the body.
    #[cfg(feature = "uploads")]
    let bp = route!(
        bp,
        "/api/uploads",
        [POST],
        "api_upload",
        |panel, who, _p, req| {
            panel.needs_full(&who)?;
            let file = req.into_bytes().await?;
            panel.upload(&who.name, file).await.map(done)
        }
    );
    #[cfg(feature = "uploads")]
    let bp = route!(
        bp,
        "/api/uploads/<id>",
        [POST],
        "api_upload_answer",
        |panel, who, p, req| {
            panel.needs_full(&who)?;
            let (id, body): (String, AnswerBody) = (p.get("id")?, req.json().await?);
            if !body.yes {
                return panel.refuse(&who.name, &id).await.map(done);
            }
            let (notice, key) = panel.approve(&who.name, &id).await?;
            let url = panel.plugin_url(&key);
            Ok(json!({ "notice": notice, "url": url }).into_response())
        }
    );
    // A POST, so the address stays out of logs and the history of the browser.
    let bp = route!(
        bp,
        "/api/person",
        [POST],
        "api_person",
        |panel, who, _p, req| {
            panel.needs_full(&who)?;
            let body: PersonBody = req.json().await?;
            Ok(json!(panel.person(&who, &body.email).await?).into_response())
        }
    );
    let bp = route!(
        bp,
        "/api/person/erase",
        [POST],
        "api_person_erase",
        |panel, who, _p, req| {
            panel.needs_full(&who)?;
            let body: PersonBody = req.json().await?;
            panel.erase_person(&who, &body.email).await.map(done)
        }
    );
    let bp = route!(
        bp,
        "/api/events",
        [GET],
        "api_events",
        |panel, _w, _p, _r| Ok(json!(panel.events()).into_response())
    );
    let bp = route!(
        bp,
        "/api/screens/<key>",
        [GET],
        "api_screen",
        |panel, _w, p, _r| {
            let key: String = p.get("key")?;
            Ok(json!(panel.screen(&key).await?).into_response())
        }
    );
    let all = vec![
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
    ];
    bp.add_route("/api/<path:rest>", all, "api_nothing", || async {
        error(HttpError::not_found("Not Found"))
    })
}

async fn log_in(panel: &Panel, req: Request) -> Reply {
    check_origin()?;
    if panel.auth.login_url().is_some() {
        return Err(HttpError::not_found("Use the login page of the site."));
    }
    let body: LoginBody = req.json().await?;
    match panel.auth.log_in(&body.name, &body.password).await? {
        true => me(panel).await,
        false => Err(HttpError::unauthorized("Wrong name or password.")),
    }
}

/// What is known about every model, for screens of your own.
fn models(panel: &Panel) -> Vec<Value> {
    let describe = |m: &Model| {
        let fields: Vec<_> = m.meta.shown().collect();
        json!({
            "slug": m.slug,
            "name": m.meta.name,
            "plural": m.meta.plural,
            "readonly": m.meta.readonly,
            "can_add": m.view().can_add,
            "fields": fields,
        })
    };
    panel.models.iter().map(describe).collect()
}

async fn save(panel: &Panel, who: &Person, model: &Model, id: Option<&str>, req: Request) -> Reply {
    let item = panel.item(model, id).await?;
    let form = as_form(model, req.json().await?, &item, id.is_none());
    Ok(match panel.save(who, model, id, &item, &form).await? {
        Saved::Done(notice) => done(notice),
        Saved::Again(form) => refused(form.problem, form.inputs),
    })
}

async fn delete(panel: &Panel, who: &Person, model: &Model, ids: &[&str]) -> Reply {
    let doomed = panel.doomed(model, ids).await?;
    if doomed.items.is_empty() {
        return Err(HttpError::not_found("Those items no longer exist."));
    }
    panel.delete(who, model, doomed).await.map(done)
}

async fn change_plugin(panel: &Panel, who: &Person, key: &str, req: Request) -> Reply {
    // Before reading the body: what someone may not change needs no checking.
    panel.needs_full(who)?;
    let body: PluginBody = req.json().await?;
    let text = |(key, value): (String, Value)| (key, text_of(&value));
    let change = Change {
        on: body.on,
        settings: body.settings.map(|s| s.into_iter().map(text).collect()),
        clear: body.clear.into_iter().collect(),
        put_back: body.put_back,
    };
    Ok(match panel.change_plugin(who, key, change).await? {
        Saved::Done(notice) => done(notice),
        Saved::Again(view) => refused(view.problem, view.inputs),
    })
}
