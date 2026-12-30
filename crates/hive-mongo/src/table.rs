//! A collection as a model in the admin panel.

use std::marker::PhantomData;

use futures_util::TryStreamExt;
use hive_admin::{AdminModel, AdminStore, ComesBack};
use hive_core::{HttpError, OrAbort};
use mongodb::Collection;
use mongodb::bson::{Bson, Document, doc, from_document, oid::ObjectId, to_document};

use crate::Mongo;

/// Shows a collection in the panel. The id of your model is a `String` and stands for `_id`.
pub struct MongoTable<T> {
    mongo: Mongo,
    name: String,
    model: PhantomData<fn() -> T>,
}

/// An id as the panel shows it, for `_id`. Ids that MongoDB made are an `ObjectId`.
fn from_text(id: &str) -> Bson {
    match ObjectId::parse_str(id) {
        Ok(id) => id.into(),
        Err(_) => id.into(),
    }
}

impl<T: AdminModel> MongoTable<T> {
    pub fn new(mongo: Mongo, collection: impl Into<String>) -> Self {
        Self {
            mongo,
            name: collection.into(),
            model: PhantomData,
        }
    }

    async fn collection(&self) -> Result<Collection<Document>, HttpError> {
        Ok(self.mongo.database().await?.collection(&self.name))
    }

    /// The name of the field with the id in the model.
    fn id() -> String {
        let fields = T::meta().fields;
        let id = fields.into_iter().find(|field| field.id);
        id.map_or_else(|| "id".to_string(), |field| field.key)
    }

    fn read(mut found: Document) -> Result<T, HttpError> {
        if let Some(id) = found.remove("_id") {
            let id = match id {
                Bson::ObjectId(id) => id.to_hex(),
                Bson::String(id) => id,
                other => other.into_relaxed_extjson().to_string(),
            };
            found.insert(Self::id(), id);
        }
        Ok(from_document(found)?)
    }

    /// The fields, and the id apart from them.
    fn write(item: &T) -> Result<(Document, Option<Bson>), HttpError> {
        let mut fields = to_document(item)?;
        let id = fields.remove(Self::id());
        let id = id.and_then(|id| id.as_str().map(str::to_string));
        Ok((
            fields,
            id.filter(|id| !id.is_empty()).map(|id| from_text(&id)),
        ))
    }

    async fn insert(&self, item: &T) -> Result<String, HttpError> {
        let (mut fields, id) = Self::write(item)?;
        let id = id.unwrap_or_else(|| ObjectId::new().into());
        fields.insert("_id", id.clone());
        self.collection().await?.insert_one(fields).await?;
        Ok(match id {
            Bson::ObjectId(id) => id.to_hex(),
            other => other.as_str().unwrap_or_default().to_string(),
        })
    }
}

impl<T: AdminModel> AdminStore<T> for MongoTable<T> {
    async fn all(&self) -> Result<Vec<T>, HttpError> {
        let collection = self.collection().await?;
        let newest = doc! { "_id": -1 };
        let found = collection.find(doc! {}).sort(newest).await?;
        let found: Vec<Document> = found.try_collect().await?;
        found.into_iter().map(Self::read).collect()
    }

    async fn get(&self, id: &str) -> Result<Option<T>, HttpError> {
        let filter = doc! { "_id": from_text(id) };
        let found = self.collection().await?.find_one(filter).await?;
        found.map(Self::read).transpose()
    }

    async fn create(&self, item: T) -> Result<(), HttpError> {
        self.insert(&item).await.map(drop)
    }

    async fn add(&self, item: T) -> Result<Option<String>, HttpError> {
        self.insert(&item).await.map(Some)
    }

    async fn update(&self, id: &str, item: T) -> Result<(), HttpError> {
        let (fields, _) = Self::write(&item)?;
        let filter = doc! { "_id": from_text(id) };
        let collection = self.collection().await?;
        let done = collection
            .update_one(filter, doc! { "$set": fields })
            .await?;
        (done.matched_count > 0).then_some(()).or_404()
    }

    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        let filter = doc! { "_id": from_text(id) };
        self.collection().await?.delete_one(filter).await?;
        Ok(())
    }

    /// Only if the struct has every field, so not without someone looking.
    fn comes_back(&self) -> ComesBack {
        ComesBack::Same
    }
}
