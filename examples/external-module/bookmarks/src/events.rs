//! Events the module emits, in the shape every module uses: `{"before": …, "after": …}`. The
//! official `audit` module records them; `webhooks` delivers them. An event is written in the
//! SAME transaction as the change it describes. Each event is declared from its payload type
//! (`EventInfo::of`), so its JSON Schema is part of the module's contract.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;

pub(crate) const BOOKMARK_CREATED: EventInfo =
    EventInfo::of::<BookmarkCreated>("A bookmark was created.");
pub(crate) const BOOKMARK_DELETED: EventInfo =
    EventInfo::of::<BookmarkDeleted>("A bookmark was deleted.");

/// A bookmark, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BookmarkSnapshot {
    pub url: String,
    pub title: String,
}

/// Payload of `bookmarks.bookmark_created`: `after` is the new bookmark.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BookmarkCreated(pub Change<BookmarkSnapshot>);

impl Event for BookmarkCreated {
    const NAME: &'static str = "bookmarks.bookmark_created";
}

/// Payload of `bookmarks.bookmark_deleted`: `before` is the deleted bookmark.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BookmarkDeleted(pub Change<BookmarkSnapshot>);

impl Event for BookmarkDeleted {
    const NAME: &'static str = "bookmarks.bookmark_deleted";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![BOOKMARK_CREATED, BOOKMARK_DELETED]
}

/// The subject of an event about bookmark `id`: `<kind>:<id>`.
pub(crate) fn subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("bookmarks.bookmark:{id}"))
}
