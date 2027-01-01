//! What goes with the kinds of record of the registry, all business-neutral:
//!
//! - **Lifecycle events** ([`ResourceEvent`]): the owning module declares through `Manifest::resource_events`
//!   which event means an object "no longer accepts new interactions" ([`ResourceChange::Closed`]) or "was
//!   removed" ([`ResourceChange::Removed`]). A module that attaches data to another module's objects listens to those events without needing to know who the owning module is.
//! - **Author badges** ([`BadgeResolver`]): a module registers a badge computer for a kind of object
//!   (`context.badge_source(...)`), e.g. `owner` for the person managing a record, `verified_member` for
//!   someone the owning module has verified. The asker receives stable badge codes and does not know which module
//!   computed them.
//! - **Trees** ([`ResourceTree`]): the children of a record of a kind that forms a tree (`context.resource_tree(...)`).
//! - **History** ([`RecordHistory`]): what happened to a record, published by the module that keeps the log.

use uuid::Uuid;

use crate::access::Principal;
use crate::error::Error;
use crate::i18n::Language;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// What an event of the owning module means for its object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResourceChange {
    /// No longer accepts new interactions (e.g. the article is archived); existing ones stay viewable.
    Closed,
    /// Removed (e.g. deleted): stops accepting interactions and hides everything attached to it.
    Removed,
}

/// A lifecycle event of a kind of object: event `event` (declared by the owning module itself in
/// `Manifest::events`) with subject `<kind>:<id>` means `change` for the object `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResourceEvent {
    pub event: &'static str,
    pub kind: &'static str,
    pub change: ResourceChange,
}

impl ResourceEvent {
    /// Event `event` reports `change` for objects of kind `kind`.
    pub const fn new(event: &'static str, kind: &'static str, change: ResourceChange) -> Self {
        ResourceEvent { event, kind, change }
    }

    /// ID of the object in the `<kind>:<id>` subject of an event; `None` when the subject is not of
    /// this kind.
    pub fn id_in<'a>(&self, subject: &'a str) -> Option<&'a str> {
        subject
            .strip_prefix(self.kind)
            .and_then(|rest| rest.strip_prefix(':'))
            .filter(|id| !id.is_empty())
    }
}

/// Computer of an author's badges on a kind of object.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait BadgeResolver: Send + Sync {
    /// The badges `author` has on object `id` (only among the badges declared at registration; other
    /// badges are dropped). Empty when the object has none.
    async fn badges(
        &self,
        tenant: &TenantContext,
        id: &str,
        author: &Principal,
    ) -> Result<Vec<&'static str>, Error>;
}

/// Points to an object in the registry: kind (`<module>.<kind>`) and ID. Build it with [`ResourceRef::new`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ResourceRef {
    pub kind: String,
    pub id: String,
}

impl ResourceRef {
    /// The object `id` of type `kind`.
    pub fn new(kind: impl Into<String>, id: impl Into<String>) -> Self {
        ResourceRef { kind: kind.into(), id: id.into() }
    }
}

/// The tree of a kind whose records have children (e.g. categories with sub-categories). A kind without one is flat.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait ResourceTree: Send + Sync {
    /// At most `limit` direct children of `id`, in the owning module's display order, only those strangers can
    /// see.
    async fn children(
        &self,
        tenant: &TenantContext,
        id: &str,
        language: Language,
        limit: usize,
    ) -> Result<Vec<ResourceRef>, Error>;
}

/// One history row of a record: an event recorded about that record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HistoryLine {
    pub id: Uuid,
    pub at: Timestamp,
    /// Event name, e.g. `notes.note_created`.
    pub action: String,
    pub actor_user_id: Option<Uuid>,
    /// Name of the actor, if known.
    pub actor_name: Option<String>,
    /// Human-readable sentence of the event (`EventInfo::activity`), translated; `None` when the event has none.
    pub sentence: Option<String>,
}

impl HistoryLine {
    pub fn new(id: Uuid, at: Timestamp, action: impl Into<String>) -> Self {
        HistoryLine {
            id,
            at,
            action: action.into(),
            actor_user_id: None,
            actor_name: None,
            sentence: None,
        }
    }

    pub fn actor(mut self, user_id: Option<Uuid>, name: Option<String>) -> Self {
        self.actor_user_id = user_id;
        self.actor_name = name;
        self
    }

    pub fn sentence(mut self, sentence: Option<String>) -> Self {
        self.sentence = sentence;
        self
    }
}

/// History by record, published by the module that keeps the log (`audit`) with
/// `context.provide::<dyn RecordHistory>(...)`: the one store of what happened to a record. The kernel has already
/// checked that the caller can read the record before asking.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait RecordHistory: Send + Sync {
    /// One page of the events with subject `subject` (`<kind>:<id>`), ordered by event ID (UUIDv7, so the order
    /// they were recorded): newest first unless `page` asks `asc`; the cursor is the ID of the last line. A keyset
    /// page in the provider's database. `principal` is the caller: data it may not see (personal data of the record
    /// without the module's personal permission) stays out of the sentences.
    async fn history_page(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        subject: &str,
        page: &crate::pagination::PageRequest,
        language: Language,
    ) -> Result<crate::pagination::Page<HistoryLine>, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chu_the_cua_event_vong_doi() {
        let event = ResourceEvent::new("notes.note_deleted", "notes.note", ResourceChange::Removed);
        assert_eq!(event.id_in("notes.note:abc"), Some("abc"));
        assert_eq!(event.id_in("notes.note:"), None);
        assert_eq!(event.id_in("notes.notex:abc"), None);
        assert_eq!(event.id_in("media.item:abc"), None);
    }
}
