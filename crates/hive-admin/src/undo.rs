//! Undoing what people did with items, if the plugin [`Undo`](crate::plugins::Undo) is on.

use std::sync::Arc;

use hive_core::{HttpError, OrAbort, abort};
use serde::{Deserialize, Serialize};

use crate::Model;
use crate::journal::{Change, Copy, Did, Journal};
use crate::model::{Item, Kind};
use crate::panel::{Panel, writable};
use crate::plugin::Settings;
use crate::plugins::undo::days;
use crate::registry::BuiltIn;
use crate::store::{ComesBack, empty_id};
use crate::time;

/// What went well, and how to undo it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Notice {
    pub notice: String,
    /// The id of the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
}

impl From<String> for Notice {
    fn from(notice: String) -> Self {
        Self { notice, undo: None }
    }
}

impl From<&str> for Notice {
    fn from(notice: &str) -> Self {
        notice.to_string().into()
    }
}

impl Model {
    /// Whether an item can be put back after it was deleted.
    fn comes_back(&self) -> bool {
        match self.store.comes_back() {
            ComesBack::Same => true,
            ComesBack::AsNew => !self.look.no_add,
            ComesBack::Never => false,
        }
    }

    /// Whether the item is still as `copy` has it, as far as people can change it.
    fn is_still(&self, now: &Item, copy: &Item) -> bool {
        let mut fields = self.meta.fields.iter().filter(|f| f.editable(false));
        fields.all(|f| now.get(&f.key) == copy.get(&f.key))
    }

    /// `Product “Fern”`
    pub(crate) fn called(&self, title: &str) -> String {
        match (self.meta.fields.iter()).any(|f| f.title || f.kind == Kind::Text) {
            true => format!("{} “{title}”", self.meta.name),
            false => self.meta.name.clone(),
        }
    }
}

impl Panel {
    /// Where changes are kept, if someone switched that on.
    pub fn journal(&self) -> Option<(Arc<Journal>, Arc<Settings>)> {
        let active = self.plugins.active();
        active
            .iter()
            .find_map(|plugin| match &plugin.entry.built_in {
                BuiltIn::Undo(journal) => Some((Arc::clone(journal), Arc::clone(&plugin.settings))),
                _ => None,
            })
    }

    /// The warning before deleting something.
    pub fn before_deleting(&self, model: &Model) -> String {
        match self.journal().filter(|_| model.comes_back()) {
            Some((_, settings)) => match days(&settings) {
                1 => "You can undo this for a day.".to_string(),
                days => format!("You can undo this for {days} days."),
            },
            None => "This can't be undone.".to_string(),
        }
    }

    /// Keep what someone did. Gives the id to undo it with, if that is possible. It happened
    /// already, so a problem here is only logged.
    pub async fn keep(
        &self,
        who: &str,
        model: &Model,
        did: Did,
        mut items: Vec<Copy>,
    ) -> Option<String> {
        let (journal, _) = self.journal()?;
        if items.is_empty() {
            return None;
        }
        if did == Did::Deleted && !model.comes_back() {
            // A copy would be of no use, and it may be about people.
            items.iter_mut().for_each(|copy| copy.before = None);
        }
        let change = Change {
            id: uuid::Uuid::new_v4().to_string(),
            at: time::now(),
            who: who.to_string(),
            model: model.slug.clone(),
            did,
            items,
            undone: None,
        };
        let id = change.can_undo().then(|| change.id.clone());
        match journal.add(change).await {
            Ok(()) => id,
            Err(err) => {
                tracing::error!("admin: a change can't be undone, because {err}");
                None
            }
        }
    }

    /// Make items as they were before a change. Gives the address of the list they are in.
    pub async fn undo(&self, who: &str, id: &str) -> Result<(Notice, String), HttpError> {
        let (journal, _) = self.journal().or_404()?;
        let _one_at_a_time = journal.undoing.lock().await;
        let gone = || abort(404, "This change is not kept any more.");
        let change = journal.get(id).await?.ok_or_else(gone)?;
        if let Some(who) = &change.undone {
            return Err(abort(409, format!("{who} undid this already.")));
        }
        let model = self.models.iter().find(|m| m.slug == change.model);
        let model =
            model.ok_or_else(|| abort(404, "The panel doesn't have this list any more."))?;
        writable(model)?;
        if !change.can_undo() {
            return Err(abort(400, "This can't be undone."));
        }

        let (mut done, mut copies, mut problem) = (Vec::new(), Vec::new(), None);
        for (at, copy) in change.items.iter().enumerate() {
            if !copy.can_undo() {
                continue;
            }
            match undo_one(model, change.did, copy).await {
                Ok(copy) => {
                    done.push(at);
                    copies.push(copy);
                }
                Err(err) if err.status.is_client_error() => {
                    problem = Some(err.message);
                    break;
                }
                Err(err) => {
                    tracing::error!("admin can't undo {id}: {err}");
                    problem = Some("Something went wrong.".to_string());
                    break;
                }
            }
        }
        let count = done.len();
        let titles: Vec<String> = copies.iter().map(|c| c.title.clone()).collect();
        let new_id = change
            .items
            .iter()
            .zip(&copies)
            .any(|(old, new)| old.id != new.id);
        let mut again = None;
        if count > 0 {
            // First this: doing it twice is worse than not being able to undo the undoing.
            journal.undid(id, done, who).await?;
            let did = match change.did {
                Did::Added => Did::Deleted,
                Did::Changed => Did::Changed,
                Did::Deleted => Did::Added,
            };
            again = self.keep(who, model, did, copies).await;
            let name = &model.meta.name;
            tracing::info!("admin {who} undid {:?}: {name} {titles:?}", change.did);
        }
        if let Some(problem) = problem {
            return Err(match (count, change.items.len()) {
                (0, _) => abort(409, problem),
                (_, all) => abort(409, format!("{count} of {all} were undone. {problem}")),
            });
        }
        let what = match titles.as_slice() {
            [one] => model.called(one),
            many => format!("{} {}", many.len(), model.meta.plural.to_lowercase()),
        };
        let are = if count == 1 { "is" } else { "are" };
        let notice = match change.did {
            Did::Added => format!("{what} {are} gone again."),
            Did::Changed => format!("{what} {are} as before."),
            Did::Deleted if new_id && count == 1 => format!("{what} is back, with a new number."),
            Did::Deleted if new_id => format!("{what} are back, with new numbers."),
            Did::Deleted => format!("{what} {are} back."),
        };
        let undo = again;
        Ok((Notice { notice, undo }, self.list_url(model)))
    }
}

/// Undo a change to one item. Gives what that did, so it can be undone too.
async fn undo_one(model: &Model, did: Did, copy: &Copy) -> Result<Copy, HttpError> {
    let (store, title) = (&model.store, &copy.title);
    let called = model.called(title);
    if did == Did::Deleted {
        let item = copy.before.clone().or_404()?;
        let id = match store.comes_back() {
            ComesBack::Never => return Err(abort(400, format!("{called} can't come back."))),
            ComesBack::Same => {
                store.put_back(item).await?;
                Some(copy.id.clone())
            }
            ComesBack::AsNew => add(model, item).await?,
        };
        let after = match &id {
            Some(id) => store.get(id).await?,
            None => None,
        };
        return Ok(Copy {
            id: id.unwrap_or_default(),
            title: title.clone(),
            before: None,
            after,
            undone: false,
        });
    }

    let gone = || abort(404, format!("{called} no longer exists."));
    let now = store.get(&copy.id).await?.ok_or_else(gone)?;
    let after = copy.after.as_ref().or_404()?;
    if did == Did::Added {
        if !model.is_still(&now, after) {
            let why =
                format!("{called} was changed after that. Delete it yourself if you want to.");
            return Err(abort(409, why));
        }
        store.delete(&copy.id).await?;
        return Ok(Copy {
            id: copy.id.clone(),
            title: title.clone(),
            before: Some(now),
            after: None,
            undone: false,
        });
    }

    let mut item = now.clone();
    for (field, old, new) in copy.changed(&model.meta) {
        // Other fields may be different by now; those stay.
        if now.get(&field.key) != Some(new) {
            let why = format!(
                "“{}” of {called} was changed again after that. Undo that first, or change it \
                 yourself.",
                field.label
            );
            return Err(abort(409, why));
        }
        item.insert(field.key.clone(), old.clone());
    }
    store.update(&copy.id, item).await?;
    Ok(Copy {
        id: copy.id.clone(),
        title: title.clone(),
        before: Some(now),
        after: store.get(&copy.id).await?,
        undone: false,
    })
}

/// Add an item, and find out its id.
pub(crate) async fn add(model: &Model, mut item: Item) -> Result<Option<String>, HttpError> {
    let id = model.meta.id();
    let typed = id.manual.then(|| model.meta.id_of(&item));
    if !id.manual {
        item.insert(id.key.clone(), empty_id(&model.meta));
    }
    Ok(model.store.add(item).await?.or(typed))
}
