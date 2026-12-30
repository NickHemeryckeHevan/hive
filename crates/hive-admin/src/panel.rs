//! What the panel does, without saying how it looks: the static pages and the JSON for the other
//! fronts both come from here, so they have the same rules.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use hive_core::{
    HttpError, Method, OrAbort, PathParams, Reply, Request, abort, is_cross_origin, json, request,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use serde_json::Value;

use crate::Model;
use crate::auth::{Auth, Person};
use crate::cells::{Cell, CellKind, CellView, MOST_CELLS, in_groups, rings_for, rows_for};
use crate::front::TOOL;
use crate::hooks::admin;
use crate::journal::{Copy, Did};
use crate::model::{Field, Item, Kind, text_of};
use crate::plugin::{Block, Event, Need, Screen, SettingKind};
use crate::registry::{Active, Change, Entry, NOT_YET, Refused, Registry, Task, reason};
use crate::store::{ListQuery, empty_id};
use crate::time;
use crate::undo::{self, Notice};

/// How long to wait for a job that someone starts by hand, before it goes on without them.
const PATIENCE: Duration = Duration::from_secs(10);
/// How long a plugin may take to try something, or to look for a person.
const LIMIT: Duration = Duration::from_secs(30);
/// Lines of the list of changes in the store.
const SHOWN_CHANGES: usize = 20;

/// Fields of a submitted form or a query, in order; names can repeat.
pub(crate) type Pairs = Vec<(String, String)>;

pub(crate) struct Panel {
    pub title: String,
    pub url: String,
    pub per_page: usize,
    pub models: Vec<Model>,
    pub own_cells: Vec<Cell>,
    pub plugins: Registry,
    pub auth: Auth,
}

// --- what the fronts draw ---

#[derive(Serialize)]
pub(crate) struct Home {
    pub cells: Vec<CellView>,
    /// How much waits in all cells together.
    pub waiting: usize,
    /// For the stylesheet: how much room the cells take, with the one in the middle.
    pub rings: usize,
    pub rows: usize,
}

/// One link above a list, such as "open" in "Status: All · open · done".
#[derive(Serialize)]
pub(crate) struct Link {
    pub label: String,
    pub url: String,
    pub active: bool,
}

#[derive(Serialize)]
pub(crate) struct ModelView {
    pub slug: String,
    pub name: String,
    pub plural: String,
    pub readonly: bool,
    pub can_add: bool,
}

#[derive(Serialize)]
pub(crate) struct List {
    pub model: ModelView,
    pub list_url: String,
    pub columns: Vec<Column>,
    pub filters: Vec<Filter>,
    pub rows: Vec<Row>,
    /// Filters and order to keep when someone searches.
    pub hidden: Pairs,
    pub search: Option<String>,
    /// Someone searched or filtered.
    pub narrowed: bool,
    pub total: usize,
    pub page: usize,
    pub pages: usize,
    pub previous: Option<String>,
    pub next: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Column {
    pub label: String,
    pub url: String,
    pub sorted: Option<&'static str>,
    pub number: bool,
}

#[derive(Serialize)]
pub(crate) struct Filter {
    pub label: String,
    pub links: Vec<Link>,
}

#[derive(Serialize)]
pub(crate) struct Row {
    pub id: String,
    pub title: String,
    pub url: String,
    pub cells: Vec<ListCell>,
}

#[derive(Serialize)]
pub(crate) struct ListCell {
    pub text: String,
    pub link: bool,
    pub number: bool,
    /// It is a yes or a no.
    pub bool: bool,
    pub yes: bool,
}

#[derive(Serialize)]
pub(crate) struct Form {
    pub model: ModelView,
    pub list_url: String,
    pub delete_url: Option<String>,
    pub new: bool,
    pub heading: String,
    pub inputs: Vec<Input>,
    /// What went wrong with saving.
    pub problem: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Input {
    pub name: String,
    pub label: String,
    pub help: String,
    pub kind: &'static str,
    pub choices: Vec<String>,
    pub optional: bool,
    pub editable: bool,
    /// Of a switch: `"true"` or `"false"`. Never the value of a secret.
    pub value: String,
    /// For a secret: whether there is one.
    pub is_set: bool,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Doomed {
    pub model: ModelView,
    pub list_url: String,
    pub items: Vec<DoomedItem>,
    /// Whether it can be undone, in a sentence.
    pub warning: String,
}

#[derive(Serialize)]
pub(crate) struct DoomedItem {
    pub id: String,
    pub title: String,
    #[serde(skip)]
    pub item: Item,
}

#[derive(Serialize)]
pub(crate) struct Store {
    pub groups: Vec<StoreGroup>,
    /// Where to look for what plugins keep about someone, if one of them can.
    pub person_url: Option<String>,
    /// The last changes.
    pub log: Vec<LogLine>,
    /// People can add plugins of their own.
    pub uploads: Option<UploadsView>,
    /// What went wrong with an upload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct UploadsView {
    /// These do nothing until someone says yes.
    pub waiting: Vec<WaitingView>,
    /// Someone said yes to these, but they can't be started.
    pub broken: Vec<BrokenView>,
    /// How large a file may be, in words.
    pub most: String,
}

#[derive(Serialize)]
pub(crate) struct WaitingView {
    /// Of this exact file.
    pub id: String,
    pub key: String,
    pub name: String,
    pub version: String,
    pub about: String,
    pub icon: String,
    /// The version that is here now.
    pub replaces: Option<String>,
    pub size: String,
    pub who: String,
    pub when: String,
    /// What it asks for, in sentences.
    pub asks: Vec<Ask>,
}

#[derive(Serialize)]
pub(crate) struct Ask {
    pub text: String,
    /// The version that is here now doesn't ask this.
    pub new: bool,
}

#[derive(Serialize)]
pub(crate) struct BrokenView {
    pub key: String,
    pub name: String,
    pub why: String,
}

/// Where an uploaded plugin comes from.
#[derive(Serialize)]
pub(crate) struct UploadedView {
    pub version: String,
    pub size: String,
    /// When someone said yes to it, and who.
    pub when: String,
    pub who: String,
}

#[derive(Serialize)]
pub(crate) struct LogLine {
    pub when: String,
    pub who: String,
    pub what: String,
}

#[derive(Serialize)]
pub(crate) struct StoreGroup {
    pub name: String,
    pub plugins: Vec<PluginView>,
}

#[derive(Serialize)]
pub(crate) struct PluginView {
    pub key: String,
    pub name: String,
    pub about: String,
    pub icon: String,
    pub on: bool,
    /// What to know before it is switched on, in sentences.
    pub needs: Vec<String>,
    /// Why it can't work now.
    pub missing: Option<String>,
    /// It is on, but someone should look at it.
    pub warning: Option<String>,
    pub jobs: Vec<JobView>,
    pub can_try: bool,
    pub versions: Vec<VersionView>,
    /// Its page with settings.
    pub url: String,
    pub screen_url: Option<String>,
    pub inputs: Vec<Input>,
    pub problem: Option<String>,
    /// Only for one that people uploaded.
    pub uploaded: Option<UploadedView>,
}

#[derive(Serialize)]
pub(crate) struct JobView {
    pub key: String,
    pub label: String,
    pub every: String,
    pub running: bool,
    /// When it last ran and how that went, since the server started.
    pub last: Option<String>,
    pub ok: bool,
    pub said: String,
}

/// Earlier settings, without their values.
#[derive(Serialize)]
pub(crate) struct VersionView {
    pub id: String,
    /// When they were replaced, and by whom.
    pub when: String,
    pub who: String,
    /// The settings that would change.
    pub changes: String,
}

/// What the plugins keep about someone.
#[derive(Serialize)]
pub(crate) struct PersonView {
    pub email: String,
    /// The plugins that were asked.
    pub asked: Vec<String>,
    pub found: Vec<FoundView>,
    /// Plugins that could not answer.
    pub failed: Vec<String>,
    /// Everything as a file to download.
    pub export_url: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct FoundView {
    pub plugin: String,
    pub what: String,
    pub lines: Vec<(String, String)>,
}

#[derive(Serialize)]
pub(crate) struct ScreenView {
    pub key: String,
    pub label: String,
    #[serde(flatten)]
    pub screen: Screen,
}

/// How saving ended: with a message, or with the form again.
pub(crate) enum Saved<T> {
    Done(Notice),
    Again(T),
}

/// Someone who filled in a form, or only looks at it.
struct Filled<'a> {
    form: Option<&'a Pairs>,
    errors: HashMap<String, String>,
    problem: Option<String>,
}

impl Panel {
    pub fn list_url(&self, model: &Model) -> String {
        format!("{}/{}/", self.url, model.slug)
    }

    fn item_url(&self, model: &Model, page: &str, id: &str) -> String {
        format!("{}{page}?{}", self.list_url(model), query(&[("id", id)]))
    }

    fn screen_url(&self, key: &str) -> String {
        format!("{}/_screen/{key}", self.url)
    }

    pub fn store_url(&self) -> String {
        format!("{}/_plugins/", self.url)
    }

    pub fn plugin_url(&self, key: &str) -> String {
        format!("{}{key}", self.store_url())
    }

    pub fn model(&self, params: &PathParams) -> Result<&Model, HttpError> {
        let slug: String = params.get("model")?;
        self.models.iter().find(|m| m.slug == slug).or_404()
    }

    /// Whether an address is one of the panel, and so not one of the site or of another site.
    pub fn is_inside(&self, address: &str) -> bool {
        address
            .strip_prefix(&self.url)
            .is_some_and(|rest| rest.starts_with('/') && !rest.contains(['\\', '\n', '\r']))
    }

    /// The person using the panel, if they may.
    pub async fn enter(&self) -> Result<Option<Person>, HttpError> {
        // Also when the app switched off the protection that comes with sessions.
        check_origin()?;
        Ok(self.person_here().await)
    }

    pub async fn person_here(&self) -> Option<Person> {
        self.auth.person(&self.plugins).await
    }

    /// The buttons on the login page, next to the name and password.
    pub fn ways(&self) -> Vec<impl Serialize + use<>> {
        #[cfg(feature = "sign-in")]
        return crate::plugins::sign_in::ways(self);
        #[cfg(not(feature = "sign-in"))]
        Vec::<()>::new()
    }

    /// Everyone may use models; only people with full rights may change plugins.
    pub fn needs_full(&self, who: &Person) -> Result<(), HttpError> {
        match who.full {
            true => Ok(()),
            false => Err(abort(
                403,
                "Only people with full rights can change plugins.",
            )),
        }
    }

    // --- the first screen ---

    /// The cells for this person, without the one in the middle.
    pub async fn home(&self, who: &Person) -> Home {
        let mut cells = Vec::new();
        for model in &self.models {
            let (waiting, problem) = match self.waiting(model).await {
                Ok(count) => (count.filter(|n| *n > 0), false),
                // One broken table must not take the whole page down.
                Err(err) => {
                    tracing::error!("admin can't count {}: {err}", model.meta.plural);
                    (None, true)
                }
            };
            cells.push(CellView {
                key: model.slug.clone(),
                kind: CellKind::Model,
                label: model.meta.plural.clone(),
                url: self.list_url(model),
                icon: model.icon.clone(),
                group: model.look.group.clone().unwrap_or_default(),
                tone: 0,
                waiting,
                problem,
            });
        }
        let plain = |key: &str, kind, label: &str, url, icon: &str, group: &str| CellView {
            key: key.to_string(),
            kind,
            label: label.to_string(),
            url,
            icon: icon.to_string(),
            group: group.to_string(),
            tone: 0,
            waiting: None,
            problem: false,
        };
        for cell in &self.own_cells {
            let url = cell.url.clone().unwrap_or(self.screen_url(&cell.key));
            cells.push(plain(
                &cell.key,
                CellKind::Own,
                &cell.label,
                url,
                &cell.icon,
                &cell.group,
            ));
        }
        for active in self.plugins.active().iter() {
            let info = &active.entry.info;
            if let Some(label) = &info.screen {
                let url = self.screen_url(&info.key);
                let kind = CellKind::Plugin;
                cells.push(plain(&info.key, kind, label, url, &info.icon, &info.group));
            }
        }
        let mut cells = in_groups(cells);
        let last = [
            Some(plain(
                "_account",
                CellKind::Account,
                "Your account",
                format!("{}/_account", self.url),
                "person",
                "",
            )),
            who.full.then(|| {
                let url = self.store_url();
                let count = self.plugins.warnings();
                #[cfg(feature = "uploads")]
                let count = count
                    + self
                        .uploads()
                        .map_or(0, |u| u.waiting.len() + u.broken.len());
                let warnings = Some(count).filter(|n| *n > 0);
                CellView {
                    waiting: warnings,
                    ..plain("_plugins", CellKind::Store, "Plugins", url, "plus", "")
                }
            }),
        ];
        let last: Vec<CellView> = last.into_iter().flatten().collect();
        // The rest is only in the code of an app with an enormous panel; there is a note about it.
        cells.truncate(MOST_CELLS - 1 - last.len());
        cells.extend(last);
        Home {
            waiting: cells.iter().filter_map(|c| c.waiting).sum(),
            rings: rings_for(cells.len() + 1),
            rows: rows_for(cells.len() + 1),
            cells,
        }
    }

    async fn waiting(&self, model: &Model) -> Result<Option<usize>, HttpError> {
        if let Some(count) = model.store.waiting().await? {
            return Ok(Some(count));
        }
        let Some((field, value)) = &model.look.waiting else {
            return Ok(None);
        };
        let wanted = ListQuery {
            filters: vec![(field.clone(), value.clone())],
            page: 1,
            per_page: 1,
            ..ListQuery::default()
        };
        Ok(Some(model.store.list(&wanted).await?.total))
    }

    // --- items ---

    /// `args`: what stands behind the `?` in the address.
    pub async fn list(&self, model: &Model, args: &Pairs) -> Result<List, HttpError> {
        let arg = |name: &str| first(args, name).filter(|v| !v.trim().is_empty());
        let list_url = self.list_url(model);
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
            format!("{list_url}?{}", query(&pairs))
        };
        let columns = fields
            .iter()
            .map(|f| {
                let current = wanted.sort.as_ref().filter(|(name, _)| *name == f.name);
                let next = match current {
                    Some((_, false)) => format!("-{}", f.name),
                    _ => f.name.clone(),
                };
                Column {
                    label: f.label.clone(),
                    url: with("sort", Some(&next)),
                    sorted: current.map(|(_, down)| if *down { "descending" } else { "ascending" }),
                    number: matches!(f.kind, Kind::Integer | Kind::Float),
                }
            })
            .collect();
        let filters = fields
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
                Filter {
                    label: f.label.clone(),
                    links,
                }
            })
            .collect();
        let rows = found
            .items
            .iter()
            .map(|item| {
                let id = model.meta.id_of(item);
                Row {
                    title: model.meta.title_of(item),
                    url: self.item_url(model, "edit", &id),
                    cells: fields
                        .iter()
                        .map(|f| cell(f, item, f.name == link.name))
                        .collect(),
                    id,
                }
            })
            .collect();
        let page_url = |page: usize| with("page", Some(&page.to_string()));
        Ok(List {
            columns,
            filters,
            rows,
            hidden: args
                .iter()
                .filter(|(k, v)| k != "q" && k != "page" && !v.is_empty())
                .cloned()
                .collect(),
            narrowed: wanted.search.is_some() || !wanted.filters.is_empty(),
            total: found.total,
            pages,
            previous: (wanted.page > 1).then(|| page_url(wanted.page.min(pages + 1) - 1)),
            next: (wanted.page < pages).then(|| page_url(wanted.page + 1)),
            page: wanted.page,
            search: wanted.search,
            model: model.view(),
            list_url,
        })
    }

    /// The item to change, or with `None` the start of a new one.
    pub async fn item(&self, model: &Model, id: Option<&str>) -> Result<Item, HttpError> {
        if let Some(id) = id {
            return model.store.get(id).await?.or_404();
        }
        writable(model)?;
        if model.look.no_add {
            let text = format!("{} can't be added here.", model.meta.plural);
            return Err(abort(403, text));
        }
        let mut item = Item::new();
        if !model.meta.id().manual {
            item.insert(model.meta.id().key.clone(), empty_id(&model.meta));
        }
        Ok(item)
    }

    /// The form of one item as it is.
    pub fn form(&self, model: &Model, item: &Item, new: bool) -> Form {
        let untouched = Filled {
            form: None,
            errors: HashMap::new(),
            problem: None,
        };
        self.form_with(model, item, new, untouched)
    }

    fn form_with(&self, model: &Model, item: &Item, new: bool, filled: Filled) -> Form {
        let inputs = model
            .meta
            .shown()
            .filter(|f| !new || f.editable(true))
            .map(|field| Input {
                name: field.name.clone(),
                label: field.label.clone(),
                help: field.help.clone(),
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
                    Kind::Choice(choices) => choices.clone(),
                    _ => Vec::new(),
                },
                optional: field.optional,
                value: match filled.form {
                    Some(form) if field.editable(new) => match first(form, &field.name) {
                        Some(_) if field.kind == Kind::Bool && !field.nullable => "true".into(),
                        other => other.unwrap_or_default().to_string(),
                    },
                    _ => field.input_text(item.get(&field.key)),
                },
                is_set: false,
                editable: field.editable(new) && !model.meta.readonly,
                error: filled.errors.get(&field.name).cloned(),
            })
            .collect();
        let id = model.meta.id_of(item);
        Form {
            model: model.view(),
            list_url: self.list_url(model),
            delete_url: (!new && !model.meta.readonly).then(|| self.item_url(model, "delete", &id)),
            new,
            heading: match new {
                true => format!("Add {}", model.meta.name.to_lowercase()),
                false => model.meta.title_of(item),
            },
            inputs,
            problem: filled
                .problem
                .or_else(|| (!filled.errors.is_empty()).then(|| NOT_YET.to_string())),
        }
    }

    /// Save what someone filled in. `id` is `None` for a new item.
    pub async fn save(
        &self,
        who: &Person,
        model: &Model,
        id: Option<&str>,
        item: &Item,
        form: &Pairs,
    ) -> Result<Saved<Form>, HttpError> {
        writable(model)?;
        let new = id.is_none();
        let mut filled = Filled {
            form: Some(form),
            errors: HashMap::new(),
            problem: None,
        };
        let mut changed = item.clone();
        for field in model.meta.fields.iter().filter(|f| f.editable(new)) {
            let before = item.get(&field.key).filter(|_| !new);
            match field.parse(first(form, &field.name), before) {
                Ok(value) => {
                    changed.insert(field.key.clone(), value);
                }
                Err(message) => {
                    filled.errors.insert(field.name.clone(), message);
                }
            }
        }
        if !filled.errors.is_empty() {
            return Ok(Saved::Again(self.form_with(model, item, new, filled)));
        }

        let title = model.meta.title_of(&changed);
        let saved = match id {
            Some(id) => {
                let saved = model.store.update(id, changed).await;
                saved.map(|()| Some(id.to_string()))
            }
            None => undo::add(model, changed).await,
        };
        let saved = match saved {
            Ok(id) => id,
            Err(err) if !err.status.is_client_error() => return Err(err),
            Err(err) => {
                // `invalid("title", "is taken")` in a store belongs next to that field.
                for (key, problem) in err.fields() {
                    let mut shown = model.meta.shown();
                    if let Some(field) = shown.find(|f| f.name == *key || f.key == *key) {
                        filled.errors.insert(field.name.clone(), problem.clone());
                    }
                }
                filled.problem = Some(err.message);
                return Ok(Saved::Again(self.form_with(model, item, new, filled)));
            }
        };

        let (what, did) = match new {
            true => ("added", Did::Added),
            false => ("changed", Did::Changed),
        };
        let name = &model.meta.name;
        tracing::info!("admin {} {what} {name} {title:?} {saved:?}", who.name);
        let undo = self.keep_saved(who, model, did, item, saved, &title).await;
        Ok(Saved::Done(Notice {
            notice: format!("{} was {what}.", model.called(&title)),
            undo,
        }))
    }

    /// So it can be undone. `before` is the item as it was.
    async fn keep_saved(
        &self,
        who: &Person,
        model: &Model,
        did: Did,
        before: &Item,
        id: Option<String>,
        title: &str,
    ) -> Option<String> {
        self.journal()?;
        // As it is now: a store can save something else than people typed.
        let after = match &id {
            Some(id) => model.store.get(id).await.unwrap_or_default(),
            None => None,
        };
        let copy = Copy {
            id: id.unwrap_or_default(),
            title: title.to_string(),
            before: (did == Did::Changed && after.is_some()).then(|| before.clone()),
            after,
            undone: false,
        };
        if did == Did::Changed && copy.changed(&model.meta).next().is_none() {
            return None;
        }
        self.keep(&who.name, model, did, vec![copy]).await
    }

    /// The items someone wants to delete, as far as they still exist.
    pub async fn doomed(&self, model: &Model, ids: &[&str]) -> Result<Doomed, HttpError> {
        writable(model)?;
        let mut items = Vec::new();
        for id in ids {
            if let Some(item) = model.store.get(id).await? {
                items.push(DoomedItem {
                    id: id.to_string(),
                    title: model.meta.title_of(&item),
                    item,
                });
            }
        }
        Ok(Doomed {
            model: model.view(),
            list_url: self.list_url(model),
            items,
            warning: self.before_deleting(model),
        })
    }

    /// Delete them and say so.
    pub async fn delete(
        &self,
        who: &Person,
        model: &Model,
        doomed: Doomed,
    ) -> Result<Notice, HttpError> {
        writable(model)?;
        let (mut copies, mut problem) = (Vec::new(), None);
        for DoomedItem { id, title, item } in doomed.items {
            if let Err(err) = model.store.delete(&id).await {
                problem = Some(err);
                break;
            }
            let (who, name) = (&who.name, &model.meta.name);
            tracing::info!("admin {who} deleted {name} {title:?} {id:?}");
            copies.push(Copy {
                id,
                title,
                before: Some(item),
                after: None,
                undone: false,
            });
        }
        let titles: Vec<String> = copies.iter().map(|copy| copy.title.clone()).collect();
        // Also when not all of them could be deleted.
        let undo = self.keep(&who.name, model, Did::Deleted, copies).await;
        if let Some(problem) = problem {
            return Err(problem);
        }
        let notice = match titles.as_slice() {
            [one] => format!("{} “{one}” was deleted.", model.meta.name),
            many => format!(
                "{} {} were deleted.",
                many.len(),
                model.meta.plural.to_lowercase()
            ),
        };
        Ok(Notice { notice, undo })
    }

    // --- plugins ---

    pub fn store(&self, who: &Person) -> Result<Store, HttpError> {
        self.needs_full(who)?;
        let mut groups: Vec<StoreGroup> = Vec::new();
        for entry in self.plugins.entries().iter() {
            let view = self.plugin_view(entry, None);
            match groups.iter_mut().find(|g| g.name == entry.info.group) {
                Some(group) => group.plugins.push(view),
                None => groups.push(StoreGroup {
                    name: entry.info.group.clone(),
                    plugins: vec![view],
                }),
            }
        }
        let data = self.plugins.data();
        let log = data.log.iter().take(SHOWN_CHANGES).map(|line| LogLine {
            when: time::show(line.at),
            who: line.who.clone(),
            what: match line.plugin.as_str() {
                "" => line.what.clone(),
                plugin => format!("{plugin}: {}", line.what),
            },
        });
        Ok(Store {
            groups,
            person_url: self.keeps_people().then(|| format!("{}/_person", self.url)),
            log: log.collect(),
            #[cfg(feature = "uploads")]
            uploads: self.uploads(),
            #[cfg(not(feature = "uploads"))]
            uploads: None,
            problem: None,
        })
    }

    pub fn plugin(&self, who: &Person, key: &str) -> Result<PluginView, HttpError> {
        self.needs_full(who)?;
        Ok(self.plugin_view(&*self.plugins.entry(key).or_404()?, None))
    }

    /// `refused`: what someone just filled in, and what was wrong with it.
    fn plugin_view(
        &self,
        entry: &Entry,
        refused: Option<(&Change, String, BTreeMap<String, String>)>,
    ) -> PluginView {
        let info = &entry.info;
        let state = self.plugins.state(&info.key);
        let settings = entry.settings(&state);
        let missing = entry.missing(&settings);
        let (change, problem, errors) = match refused {
            Some((change, problem, errors)) => (Some(change), Some(problem), errors),
            None => (None, None, BTreeMap::new()),
        };
        let typed = change.and_then(|c| c.settings.as_ref());
        let inputs = info
            .settings
            .iter()
            .map(|s| {
                let saved = settings.get(&s.key);
                let secret = s.kind == SettingKind::Secret;
                let value = match typed {
                    _ if secret => String::new(),
                    Some(typed) => typed.get(&s.key).cloned().unwrap_or_default(),
                    None => saved.to_string(),
                };
                Input {
                    name: s.key.clone(),
                    label: s.label.clone(),
                    // Only the panel knows where it lives.
                    help: s.help.replace("{panel}", &self.url),
                    kind: match &s.kind {
                        SettingKind::Text => "text",
                        SettingKind::Long => "long",
                        SettingKind::Secret => "secret",
                        SettingKind::Switch => "bool",
                        SettingKind::Choice(_) => "choice",
                        SettingKind::Number { .. } => "number",
                        SettingKind::Date => "date",
                    },
                    choices: match &s.kind {
                        SettingKind::Choice(choices) => choices.clone(),
                        _ => Vec::new(),
                    },
                    optional: !s.required
                        && !matches!(s.kind, SettingKind::Switch | SettingKind::Choice(_)),
                    editable: true,
                    value,
                    is_set: secret && !saved.is_empty(),
                    error: errors.get(&s.key).cloned(),
                }
            })
            .collect();
        let works = state.on && missing.is_none();
        let versions = state.history.iter().map(|version| {
            let changes = entry.changed(&state.settings, &version.settings);
            VersionView {
                id: version.id.clone(),
                when: time::show(version.at),
                who: version.who.clone(),
                changes: match changes.is_empty() {
                    true => "nothing".to_string(),
                    false => changes.join(", "),
                },
            }
        });
        PluginView {
            key: info.key.clone(),
            name: info.name.clone(),
            about: info.about.clone(),
            icon: info.icon.clone(),
            on: state.on,
            needs: entry.needs.iter().map(Need::in_words).collect(),
            warning: (missing.is_none())
                .then(|| self.plugins.warning(entry, &state))
                .flatten(),
            missing,
            jobs: match works {
                true => entry.jobs.iter().map(job_view).collect(),
                false => Vec::new(),
            },
            can_try: info.can_try,
            versions: versions.collect(),
            url: self.plugin_url(&info.key),
            screen_url: (works && info.screen.is_some()).then(|| self.screen_url(&info.key)),
            inputs,
            problem,
            #[cfg(feature = "uploads")]
            uploaded: self.uploaded(&info.key),
            #[cfg(not(feature = "uploads"))]
            uploaded: None,
        }
    }

    pub async fn change_plugin(
        &self,
        who: &Person,
        key: &str,
        change: Change,
    ) -> Result<Saved<PluginView>, HttpError> {
        self.needs_full(who)?;
        let entry = self.plugins.entry(key).or_404()?;
        let (on, name) = (change.on, &entry.info.name);
        let put_back = change.put_back.is_some();
        match self.plugins.change(&who.name, &entry, change.clone()).await {
            Ok(()) => {}
            Err(Refused::Failed(err)) => return Err(err),
            Err(Refused::Invalid(problem, errors)) => {
                let view = self.plugin_view(&entry, Some((&change, problem, errors)));
                return Ok(Saved::Again(view));
            }
        }
        let notice = match on {
            Some(true) => format!("{name} is on."),
            Some(false) => format!("{name} is off."),
            None if put_back => format!("The earlier settings of {name} are back."),
            None => format!("The settings of {name} were saved."),
        };
        Ok(Saved::Done(notice.into()))
    }

    fn running(&self, key: &str) -> Result<Active, HttpError> {
        let active = self.plugins.active();
        active.iter().find(|a| a.key == key).cloned().or_404()
    }

    /// Run a job now. It goes on in the background if it takes long, also when nobody waits.
    pub async fn run_job(&self, who: &Person, key: &str, job: &str) -> Result<String, HttpError> {
        self.needs_full(who)?;
        let plugin = self.running(key)?;
        let label = plugin.entry.task(job)?.job.label.clone();
        let (tell, told) = tokio::sync::oneshot::channel();
        let (admin, name) = (admin(), job.to_string());
        admin.app.clone().background(async move {
            let ran = match plugin.entry.task(&name) {
                Ok(task) => task.run(&plugin, &admin.ctx(&plugin, 0)).await,
                Err(_) => None,
            };
            let _ = tell.send(ran);
        });
        match tokio::time::timeout(PATIENCE, told).await {
            Err(_) => Ok(format!("{label}: still running. Look again later.")),
            Ok(Err(_)) => Err(HttpError::internal("the job was dropped")),
            Ok(Ok(None)) => Err(abort(409, format!("{label}: it runs already."))),
            Ok(Ok(Some(run))) if run.ok => Ok(said(&label, &run.said)),
            Ok(Ok(Some(run))) => Err(abort(422, format!("{label} went wrong: {}", run.said))),
        }
    }

    /// Let a plugin try what it does, with the saved settings.
    pub async fn try_out(&self, who: &Person, key: &str) -> Result<String, HttpError> {
        self.needs_full(who)?;
        let entry = self
            .plugins
            .entry(key)
            .filter(|e| e.info.can_try)
            .or_404()?;
        let settings = entry.settings(&self.plugins.state(key));
        if let Some(missing) = entry.missing(&settings) {
            return Err(abort(422, missing));
        }
        let ctx = admin().ctx_of(key, settings);
        let tried = tokio::time::timeout(LIMIT, entry.plugin.try_out(&ctx)).await;
        match tried {
            Err(_) => Err(abort(422, "It took too long.")),
            Ok(Err(err)) => Err(abort(422, format!("It didn't work: {}", reason(&err)))),
            Ok(Ok(answer)) => Ok(said("Tried", &answer)),
        }
    }

    /// Whether there is a plugin that may keep something about people.
    fn keeps_people(&self) -> bool {
        let entries = self.plugins.entries();
        entries.iter().any(|e| e.needs.contains(&Need::ReadsPeople))
    }

    /// Ask every plugin what it keeps about someone; also those that are off.
    pub async fn person(&self, who: &Person, email: &str) -> Result<PersonView, HttpError> {
        self.needs_full(who)?;
        let email = as_email(email)?;
        let (mut asked, mut found, mut failed) = (Vec::new(), Vec::new(), Vec::new());
        let mut export = Vec::new();
        for (entry, ctx) in self.people_plugins() {
            let name = &entry.info.name;
            asked.push(name.clone());
            let work = entry.plugin.find_person(&ctx, email);
            match in_time(name, work).await {
                None => failed.push(name.clone()),
                Some(all) => {
                    for one in all {
                        export.push(json!({ "from": name, "what": one.what, "data": one.data }));
                        found.push(FoundView {
                            plugin: name.clone(),
                            what: one.what,
                            lines: lines_of(&one.data),
                        });
                    }
                }
            }
        }
        let export_url = (!export.is_empty()).then(|| {
            let file = json!({ "email": email, "found": export }).to_string();
            let file = utf8_percent_encode(&file, NON_ALPHANUMERIC);
            format!("data:application/json;charset=utf-8,{file}")
        });
        Ok(PersonView {
            email: email.to_string(),
            asked,
            found,
            failed,
            export_url,
        })
    }

    /// Erase what every plugin keeps about someone. The list of changes says who did it, but not
    /// about whom.
    pub async fn erase_person(&self, who: &Person, email: &str) -> Result<String, HttpError> {
        self.needs_full(who)?;
        let email = as_email(email)?;
        let (mut count, mut failed) = (0, Vec::new());
        for (entry, ctx) in self.people_plugins() {
            let name = &entry.info.name;
            match in_time(name, entry.plugin.erase_person(&ctx, email)).await {
                None => failed.push(name.clone()),
                Some(erased) => count += erased,
            }
        }
        let things = if count == 1 { "thing" } else { "things" };
        let what = format!("Erased {count} {things} about a person");
        tracing::info!("admin {}: {what}", who.name);
        self.plugins.note(&who.name, &what).await?;
        match failed.is_empty() {
            true => Ok(format!("Erased {count} {things}.")),
            false => Err(abort(
                422,
                format!(
                    "Erased {count} {things}, but this went wrong in: {}. Try again.",
                    failed.join(", ")
                ),
            )),
        }
    }

    fn people_plugins(&self) -> Vec<(Arc<Entry>, crate::Ctx)> {
        let entries = self.plugins.entries();
        let reads = |entry: &&Arc<Entry>| entry.needs.contains(&Need::ReadsPeople);
        let asked = entries.iter().filter(reads).map(|entry| {
            let key = &entry.info.key;
            let settings = entry.settings(&self.plugins.state(key));
            (Arc::clone(entry), admin().ctx_of(key, settings))
        });
        asked.collect()
    }

    /// The events that can happen: of the app, and of plugins.
    pub fn events(&self) -> Vec<Event> {
        let entries = self.plugins.entries();
        let plugins = entries.iter().flat_map(|e| &e.events);
        self.plugins
            .app_events
            .iter()
            .chain(plugins)
            .cloned()
            .collect()
    }

    /// What the own screen of a plugin shows.
    pub async fn screen(&self, key: &str) -> Result<ScreenView, HttpError> {
        let plugin = self.running(key)?;
        let label = plugin.entry.info.screen.clone();
        let label = label.or_404()?;
        let mut screen = plugin.plugin.screen(&admin().ctx(&plugin, 0)).await?;
        for block in &mut screen.blocks {
            if let Block::Page { url, .. } = block {
                *url = format!("{}{TOOL}{key}/{url}", self.url);
            }
        }
        Ok(ScreenView {
            key: key.to_string(),
            label,
            screen,
        })
    }

    /// A page that a plugin made itself, inside its screen.
    pub async fn tool(&self, key: &str, path: &str, req: Request) -> Reply {
        let plugin = self.running(key)?;
        let ctx = admin().ctx(&plugin, 0);
        plugin.plugin.on_panel(&ctx, path, req).await
    }

    /// What someone reads on the page of their account.
    pub fn about_account(&self, who: &Person) -> Vec<&'static str> {
        let mut lines = vec![match who.full {
            true => "You can change everything here, plugins too.",
            false => "You can change everything here, except plugins.",
        }];
        if !who.by.is_empty() {
            lines.push("Someone put your address on the list of the plugin that lets you in.");
        } else if self.auth.uses_config() {
            lines.push(
                "The name and password are settings of the server: HIVE_ADMIN_USER and \
                 HIVE_ADMIN_PASSWORD. A new password logs everyone out.",
            );
        }
        lines
    }
}

impl Model {
    pub fn view(&self) -> ModelView {
        ModelView {
            slug: self.slug.clone(),
            name: self.meta.name.clone(),
            plural: self.meta.plural.clone(),
            readonly: self.meta.readonly,
            can_add: !self.meta.readonly && !self.look.no_add,
        }
    }
}

pub(crate) fn writable(model: &Model) -> Result<(), HttpError> {
    match model.meta.readonly {
        true => Err(abort(
            403,
            format!("{} can only be looked at.", model.meta.plural),
        )),
        false => Ok(()),
    }
}

pub(crate) fn check_origin() -> Result<(), HttpError> {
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
fn cell(field: &Field, item: &Item, link: bool) -> ListCell {
    const MAX: usize = 80;
    let value = item.get(&field.key);
    let mut text = match value {
        Some(Value::Bool(yes)) => if *yes { "Yes" } else { "No" }.to_string(),
        Some(Value::Array(_) | Value::Object(_)) => {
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
    ListCell {
        link,
        number: matches!(field.kind, Kind::Integer | Kind::Float),
        yes: value == Some(&Value::Bool(true)),
        bool: field.kind == Kind::Bool && !text.is_empty(),
        text,
    }
}

pub(crate) fn first<'a>(pairs: &'a Pairs, name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

pub(crate) fn query(pairs: &[(&str, &str)]) -> String {
    serde_urlencoded::to_string(pairs).unwrap_or_default()
}

/// Every `id` in a form or query.
pub(crate) fn ids_of(pairs: &Pairs) -> Vec<&str> {
    pairs
        .iter()
        .filter(|(k, _)| k == "id")
        .map(|(_, v)| v.as_str())
        .collect()
}

fn job_view(task: &Task) -> JobView {
    let last = task.last();
    JobView {
        key: task.job.key.clone(),
        label: task.job.label.clone(),
        every: time::every(task.job.every.as_secs()),
        running: task.is_running(),
        last: last.as_ref().map(|run| time::show(run.at)),
        ok: last.as_ref().is_none_or(|run| run.ok),
        said: last.map(|run| run.said).unwrap_or_default(),
    }
}

/// `Fetch reviews: 12 fetched`
fn said(label: &str, what: &str) -> String {
    match what.is_empty() {
        true => format!("{label}: done."),
        false => format!("{label}: {what}"),
    }
}

fn as_email(text: &str) -> Result<&str, HttpError> {
    let text = text.trim();
    let fits = text
        .split_once('@')
        .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
    match fits {
        true => Ok(text),
        false => Err(abort(422, "Enter an email address.")),
    }
}

/// What a plugin answers, or `None` if it fails or takes too long; that is logged.
async fn in_time<T>(name: &str, work: impl Future<Output = Result<T, HttpError>>) -> Option<T> {
    let why = match tokio::time::timeout(LIMIT, work).await {
        Ok(Ok(answer)) => return Some(answer),
        Ok(Err(err)) => reason(&err).to_string(),
        Err(_) => "it took too long".to_string(),
    };
    tracing::error!("plugin {name}, looking for a person: {why}");
    None
}

/// The names and values of an object; anything else is one line.
fn lines_of(data: &Value) -> Vec<(String, String)> {
    match data {
        Value::Object(all) => all.iter().map(|(k, v)| (k.clone(), text_of(v))).collect(),
        other => vec![(String::new(), text_of(other))],
    }
}
