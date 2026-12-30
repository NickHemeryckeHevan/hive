//! Where the items come from.

use std::cmp::Ordering;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hive_core::{BoxFuture, HttpError, OrAbort, abort};
use serde_json::{Value, json};

use crate::model::{AdminModel, Item, Kind, ModelMeta, text_of};

/// What the list page asks for.
#[derive(Debug, Clone, Default)]
pub struct ListQuery {
    /// Text someone searches for.
    pub search: Option<String>,
    /// Field name and whether it is descending. Always the name of a field of the model, so safe
    /// to use as a column name.
    pub sort: Option<(String, bool)>,
    /// Field name and the text its value must equal. The names are safe too, the values not:
    /// pass those as parameters.
    pub filters: Vec<(String, String)>,
    /// Counts from 1.
    pub page: usize,
    pub per_page: usize,
}

impl ListQuery {
    /// How many items to skip.
    pub fn offset(&self) -> usize {
        self.page.saturating_sub(1).saturating_mul(self.per_page)
    }
}

/// One page of items and how many there are in all pages together.
#[derive(Debug, Clone)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: usize,
}

/// Connects a model to where its items are kept: a database, an API, a list in memory.
///
/// ```ignore
/// impl AdminStore<Task> for Db {
///     async fn all(&self) -> Result<Vec<Task>, HttpError> { … }
///     async fn get(&self, id: &str) -> Result<Option<Task>, HttpError> { … }
///     async fn create(&self, task: Task) -> Result<(), HttpError> { … }
///     async fn update(&self, id: &str, task: Task) -> Result<(), HttpError> { … }
///     async fn delete(&self, id: &str) -> Result<(), HttpError> { … }
/// }
/// ```
///
/// `abort(400, "That title is taken")` from `create` or `update` is shown above the form.
pub trait AdminStore<T: AdminModel>: Send + Sync + 'static {
    /// Every item. The default [`list`](Self::list) searches, sorts and pages through these.
    fn all(&self) -> impl Future<Output = Result<Vec<T>, HttpError>> + Send;

    /// One page of items. Replace this for large tables, so the database does the work.
    fn list(&self, query: &ListQuery) -> impl Future<Output = Result<Page<T>, HttpError>> + Send {
        async move { page_of(self.all().await?, query) }
    }

    fn get(&self, id: &str) -> impl Future<Output = Result<Option<T>, HttpError>> + Send;

    /// Add an item. Its id is still empty (0 or ""; a nil UUID) for you to fill in, unless the
    /// field is `#[admin(id, manual)]`.
    fn create(&self, item: T) -> impl Future<Output = Result<(), HttpError>> + Send;

    fn update(&self, id: &str, item: T) -> impl Future<Output = Result<(), HttpError>> + Send;

    fn delete(&self, id: &str) -> impl Future<Output = Result<(), HttpError>> + Send;

    /// The same as [`create`](Self::create), and says which id the item got. Only used to undo
    /// adding it; without this, people delete it themselves.
    fn add(&self, item: T) -> impl Future<Output = Result<Option<String>, HttpError>> + Send {
        async move { self.create(item).await.map(|()| None) }
    }

    /// Whether a deleted item can come back, for [`Undo`](crate::plugins::Undo).
    fn comes_back(&self) -> ComesBack {
        ComesBack::AsNew
    }

    /// Put back a deleted item, with the id it had. Only used with [`ComesBack::Same`].
    fn put_back(&self, item: T) -> impl Future<Output = Result<(), HttpError>> + Send {
        self.create(item)
    }

    /// How many items wait for someone, for the number on the cell. `None`: count what
    /// `#[admin(waiting("status", "new"))]` on the model says, if anything. Asked for on every
    /// page of the panel, so keep it quick.
    fn waiting(&self) -> impl Future<Output = Result<Option<usize>, HttpError>> + Send {
        async { Ok(None) }
    }
}

/// What happens when someone undoes deleting an item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ComesBack {
    /// [`AdminStore::create`] makes it again, with a new id if the store chooses those. Not for a
    /// model where people can't add items: there it never comes back.
    AsNew,
    /// [`AdminStore::put_back`] puts it back with the id it had, so links to it work again.
    Same,
    /// It can't, for example because other things are deleted with it.
    Never,
}

impl<T: AdminModel, S: AdminStore<T>> AdminStore<T> for Arc<S> {
    async fn all(&self) -> Result<Vec<T>, HttpError> {
        (**self).all().await
    }
    async fn list(&self, query: &ListQuery) -> Result<Page<T>, HttpError> {
        (**self).list(query).await
    }
    async fn get(&self, id: &str) -> Result<Option<T>, HttpError> {
        (**self).get(id).await
    }
    async fn create(&self, item: T) -> Result<(), HttpError> {
        (**self).create(item).await
    }
    async fn update(&self, id: &str, item: T) -> Result<(), HttpError> {
        (**self).update(id, item).await
    }
    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        (**self).delete(id).await
    }
    async fn add(&self, item: T) -> Result<Option<String>, HttpError> {
        (**self).add(item).await
    }
    fn comes_back(&self) -> ComesBack {
        (**self).comes_back()
    }
    async fn put_back(&self, item: T) -> Result<(), HttpError> {
        (**self).put_back(item).await
    }
    async fn waiting(&self) -> Result<Option<usize>, HttpError> {
        (**self).waiting().await
    }
}

/// Search, filter, sort and page through items in memory.
fn page_of<T: AdminModel>(all: Vec<T>, query: &ListQuery) -> Result<Page<T>, HttpError> {
    let meta = T::meta();
    let key = |name: &str| {
        let field = meta.fields.iter().find(|f| f.name == name);
        field.map_or(name.to_string(), |f| f.key.clone())
    };
    let needle = query.search.as_deref().unwrap_or_default().to_lowercase();
    let filters: Vec<(String, &String)> = query.filters.iter().map(|(n, v)| (key(n), v)).collect();

    let mut rows = Vec::new();
    for item in all {
        let json = to_item(&item)?;
        let found = needle.is_empty()
            || meta
                .shown()
                .filter_map(|f| json.get(&f.key))
                .any(|v| text_of(v).to_lowercase().contains(&needle));
        let fits = filters
            .iter()
            .all(|(key, want)| json.get(key).map(text_of).unwrap_or_default() == **want);
        if found && fits {
            rows.push((json, item));
        }
    }
    if let Some((name, descending)) = &query.sort {
        let key = key(name);
        rows.sort_by(|(a, _), (b, _)| {
            let order = compare(a.get(&key), b.get(&key));
            if *descending { order.reverse() } else { order }
        });
    }
    let total = rows.len();
    let items = rows
        .into_iter()
        .skip(query.offset())
        .take(query.per_page)
        .map(|(_, item)| item)
        .collect();
    Ok(Page { items, total })
}

fn compare(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    let (a, b) = (a.unwrap_or(&Value::Null), b.unwrap_or(&Value::Null));
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Less,
        (_, Value::Null) => Ordering::Greater,
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => x
                .as_f64()
                .partial_cmp(&y.as_f64())
                .unwrap_or(Ordering::Equal),
        },
        _ => text_of(a).to_lowercase().cmp(&text_of(b).to_lowercase()),
    }
}

fn to_item<T: AdminModel>(item: &T) -> Result<Item, HttpError> {
    match serde_json::to_value(item)? {
        Value::Object(map) => Ok(map),
        _ => Err(HttpError::internal(
            "an AdminModel must serialize to an object",
        )),
    }
}

fn from_item<T: AdminModel>(item: Item) -> Result<T, HttpError> {
    serde_json::from_value(Value::Object(item)).map_err(|e| abort(400, format!("Not saved: {e}.")))
}

/// The id of an item that has none yet.
pub(crate) fn empty_id(meta: &ModelMeta) -> Value {
    let id = meta.id();
    match id.kind {
        _ if id.nullable => Value::Null,
        Kind::Integer => json!(0),
        _ => json!(""),
    }
}

/// An [`AdminStore`] without its types, so the panel can hold different ones.
pub(crate) trait Resource: Send + Sync {
    fn list<'a>(&'a self, query: &'a ListQuery) -> BoxFuture<'a, Result<Page<Item>, HttpError>>;
    fn get<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Item>, HttpError>>;
    /// The id it got, if the store says so.
    fn add(&self, item: Item) -> BoxFuture<'_, Result<Option<String>, HttpError>>;
    fn comes_back(&self) -> ComesBack;
    fn put_back(&self, item: Item) -> BoxFuture<'_, Result<(), HttpError>>;
    fn update<'a>(&'a self, id: &'a str, item: Item) -> BoxFuture<'a, Result<(), HttpError>>;
    fn delete<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), HttpError>>;
    fn waiting(&self) -> BoxFuture<'_, Result<Option<usize>, HttpError>>;
}

pub(crate) struct Typed<T, S> {
    store: S,
    _item: PhantomData<fn() -> T>,
}

impl<T, S> Typed<T, S> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            _item: PhantomData,
        }
    }
}

impl<T: AdminModel, S: AdminStore<T>> Resource for Typed<T, S> {
    fn list<'a>(&'a self, query: &'a ListQuery) -> BoxFuture<'a, Result<Page<Item>, HttpError>> {
        Box::pin(async move {
            let page = self.store.list(query).await?;
            Ok(Page {
                items: page.items.iter().map(to_item).collect::<Result<_, _>>()?,
                total: page.total,
            })
        })
    }

    fn get<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Item>, HttpError>> {
        Box::pin(async move { self.store.get(id).await?.as_ref().map(to_item).transpose() })
    }

    fn add(&self, mut item: Item) -> BoxFuture<'_, Result<Option<String>, HttpError>> {
        Box::pin(async move {
            let meta = T::meta();
            let item = match from_item::<T>(item.clone()) {
                // `Uuid` doesn't read "".
                Err(_) if item.get(&meta.id().key) == Some(&json!("")) => {
                    item.insert(meta.id().key.clone(), uuid::Uuid::nil().to_string().into());
                    from_item(item)?
                }
                other => other?,
            };
            self.store.add(item).await
        })
    }

    fn comes_back(&self) -> ComesBack {
        self.store.comes_back()
    }

    fn put_back(&self, item: Item) -> BoxFuture<'_, Result<(), HttpError>> {
        Box::pin(async move { self.store.put_back(from_item(item)?).await })
    }

    fn update<'a>(&'a self, id: &'a str, item: Item) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(async move { self.store.update(id, from_item(item)?).await })
    }

    fn delete<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(async move { self.store.delete(id).await })
    }

    fn waiting(&self) -> BoxFuture<'_, Result<Option<usize>, HttpError>> {
        Box::pin(self.store.waiting())
    }
}

/// A list of items in memory, for trying things out and for tests: a restart empties it.
///
/// New items get the next number as id, or a random UUID if the id is a text.
#[derive(Debug)]
pub struct MemoryTable<T> {
    items: Mutex<Vec<T>>,
}

impl<T> Default for MemoryTable<T> {
    fn default() -> Self {
        Self::new([])
    }
}

impl<T> MemoryTable<T> {
    pub fn new(items: impl IntoIterator<Item = T>) -> Self {
        Self {
            items: Mutex::new(items.into_iter().collect()),
        }
    }

    /// The items, to read or change from your own handlers.
    pub fn items(&self) -> MutexGuard<'_, Vec<T>> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T: AdminModel> MemoryTable<T> {
    fn find(items: &[T], id: &str) -> Result<Option<usize>, HttpError> {
        let meta = T::meta();
        for (at, item) in items.iter().enumerate() {
            if meta.id_of(&to_item(item)?) == id {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }
}

impl<T: AdminModel + Clone> AdminStore<T> for MemoryTable<T> {
    async fn all(&self) -> Result<Vec<T>, HttpError> {
        Ok(self.items().clone())
    }

    async fn get(&self, id: &str) -> Result<Option<T>, HttpError> {
        let items = self.items();
        Ok(Self::find(&items, id)?.map(|at| items[at].clone()))
    }

    async fn create(&self, item: T) -> Result<(), HttpError> {
        self.add(item).await.map(drop)
    }

    async fn add(&self, item: T) -> Result<Option<String>, HttpError> {
        let meta = T::meta();
        let id = meta.id();
        let mut items = self.items();
        if id.manual {
            drop(items);
            let id = meta.id_of(&to_item(&item)?);
            return self.put_back(item).await.map(|()| Some(id));
        }
        let new_id = match id.kind {
            Kind::Integer => {
                let mut highest = 0;
                for item in items.iter() {
                    highest = highest.max(to_item(item)?[&id.key].as_i64().unwrap_or(0));
                }
                json!(highest + 1)
            }
            _ => json!(uuid::Uuid::new_v4().to_string()),
        };
        let mut json = to_item(&item)?;
        json.insert(id.key.clone(), new_id);
        let given = meta.id_of(&json);
        items.push(from_item(json)?);
        Ok(Some(given))
    }

    fn comes_back(&self) -> ComesBack {
        ComesBack::Same
    }

    async fn put_back(&self, item: T) -> Result<(), HttpError> {
        let meta = T::meta();
        let mut items = self.items();
        if Self::find(&items, &meta.id_of(&to_item(&item)?))?.is_some() {
            let label = meta.id().label.to_lowercase();
            return Err(abort(400, format!("That {label} is taken.")));
        }
        items.push(item);
        Ok(())
    }

    async fn update(&self, id: &str, item: T) -> Result<(), HttpError> {
        let mut items = self.items();
        let at = Self::find(&items, id)?.or_404()?;
        items[at] = item;
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        let mut items = self.items();
        if let Some(at) = Self::find(&items, id)? {
            items.remove(at);
        }
        Ok(())
    }
}
