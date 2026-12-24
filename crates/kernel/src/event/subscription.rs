//! Receiving events: [`EventHandler`] and [`Subscription`] (`StartContext::subscribe`).

use std::sync::Arc;

use super::Delivered;
use crate::error::Error;

/// An event receiver. When it returns an error (or panics, or runs too long) the event is delivered again
/// later to this module only; the other subscribing modules are not held up.
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[async_trait::async_trait]
pub trait EventHandler: Send + Sync {
    async fn handle(&self, event: &Delivered) -> Result<(), Error>;
}

/// Subscribes to events named `event` (or to every event, with [`Subscription::ALL`]).
///
/// The handler gets each event **at least once** and **in no guaranteed order**: the same event may come again
/// (compare [`Delivered::id`]), and a later event may come before an earlier one, because a failed delivery is
/// retried alone while the events after it go on. A handler that keeps a state per record compares
/// [`Delivered::occurred_at`] (or a version in the payload) with what it stored, and ignores what is older.
#[derive(Clone)]
pub struct Subscription {
    pub(super) event: &'static str,
    pub(super) handler: Arc<dyn EventHandler>,
    optional: bool,
    pub(super) while_read_only: bool,
}

impl Subscription {
    /// Use as `event` to receive every event of every module (e.g. the audit log).
    pub const ALL: &'static str = "*";

    pub fn new(event: &'static str, handler: Arc<dyn EventHandler>) -> Self {
        Subscription { event, handler, optional: false, while_read_only: false }
    }

    /// Like [`new`](Self::new), but for events of a module that MAY NOT be installed:
    /// when no module declares `event` the registry only logs at `info`
    /// level instead of failing startup. Used when a module registered earlier listens to a module registered
    /// later (e.g. `notifications` listens to `notes.note_created`).
    pub fn optional(event: &'static str, handler: Arc<dyn EventHandler>) -> Self {
        Subscription { event, handler, optional: true, while_read_only: false }
    }

    /// Receives the event also while the tenant's plan makes it read-only (a suspended subscription), when the other
    /// subscriptions of the module are skipped: such an event is not delivered later (a module catches up with
    /// [`Manifest::after_missed_events`](crate::module::Manifest::after_missed_events)). Only for work the law requires
    /// at any time, like [`Routes::allowed_while_read_only`](crate::http::Routes::allowed_while_read_only). Not needed
    /// for [`USER_DELETED`](crate::privacy::USER_DELETED), which no plan holds back.
    #[must_use]
    pub fn allowed_while_read_only(mut self) -> Self {
        self.while_read_only = true;
        self
    }

    pub fn event(&self) -> &'static str {
        self.event
    }

    /// `true` when created with [`optional`](Self::optional).
    pub fn is_optional(&self) -> bool {
        self.optional
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("event", &self.event)
            .field("optional", &self.optional)
            .finish_non_exhaustive()
    }
}
