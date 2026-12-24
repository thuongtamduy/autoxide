//! Shared fake notification sender for other modules' tests (feature `testing`, declared only in
//! `[dev-dependencies]`).
//!
//! Behaves like the real `notifications` in the way other modules rely on: the same tenant, kind, recipient and `dedupe_key`
//! does not create a second message (recipients compared as given: the real module also folds email case and phone
//! formats). A notification with an invalid `dedupe_key`, `params` or list of units is refused as the real module does
//! (links are not checked: which hosts are allowed is the server's setting), and
//! [`FakeNotifier::content_for`] shows what one person of it would get. It sends nothing, looks nobody up and does not
//! validate declared kinds: it only remembers, so tests can read back. The [`Outcome`] is always empty.
//!
//! ```ignore
//! let notifier = Arc::new(FakeNotifier::new());
//! let app = TestApp::builder(test).provide::<dyn Notifier>(notifier.clone()).module(my_module()).build().await?;
//! assert_eq!(notifier.sent()[0].kind, "orders.order_shipped");
//! ```

use std::sync::{Mutex, MutexGuard, PoisonError};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use serde_json::Value;
use uuid::Uuid;

use super::{Notification, NotificationKind, Notifier, Outcome, Recipient};

#[derive(Default)]
struct State {
    /// Keys of the declared kinds, in order.
    kinds: Vec<String>,
    /// Messages created, with their tenant (one per tenant, kind, recipient and `dedupe_key`).
    sent: Vec<(TenantId, Notification)>,
    /// Every `notify` call, including duplicate keys.
    calls: Vec<Notification>,
}

/// Fake notification sender, keeping everything in memory. Publish it into the app with
/// `TestApp::builder(…).provide::<dyn Notifier>(notifier.clone())`.
#[derive(Default)]
pub struct FakeNotifier {
    state: Mutex<State>,
}

// Khoá `Mutex` mà không `unwrap`: test khác panic giữa chừng thì vẫn đọc tiếp dữ liệu bên trong.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeNotifier {
    pub fn new() -> Self {
        FakeNotifier::default()
    }

    /// Messages created, in order: calling again for the same tenant with the same kind, recipient and `dedupe_key` adds no message, as in
    /// `notifications`.
    pub fn sent(&self) -> Vec<Notification> {
        lock(&self.state).sent.iter().map(|(_, notification)| notification.clone()).collect()
    }

    /// Like [`sent`](Self::sent), only those sent to `tenant`.
    pub fn sent_to(&self, tenant: TenantId) -> Vec<Notification> {
        let state = lock(&self.state);
        state.sent.iter().filter(|(of, _)| *of == tenant).map(|(_, sent)| sent.clone()).collect()
    }

    /// Every `notify` call, including duplicate `dedupe_key` and refused ones (counts how many times the module called).
    pub fn calls(&self) -> Vec<Notification> {
        lock(&self.state).calls.clone()
    }

    /// Keys of the kinds the module declared (`declare`), in order.
    pub fn kinds(&self) -> Vec<String> {
        lock(&self.state).kinds.clone()
    }

    /// The `params` and link in the message of a person who reaches exactly the units `reached`, by the rule of the real
    /// module: for [`Recipient::HoldersAcross`], the sums over those units and the link that goes with them (`None`: they
    /// reach no unit of the notification and get nothing); for any other recipient, those of the notification.
    pub fn content_for(
        notification: &Notification,
        reached: &[Uuid],
    ) -> Option<(Value, Option<String>)> {
        let (params, link) = (&notification.params, notification.link.as_deref());
        match &notification.recipient {
            Recipient::HoldersAcross(to) => to.content_for(reached, params, link),
            _ => Some((params.clone(), link.map(str::to_owned))),
        }
    }

    /// Forgets every message received (keeps the declared kinds).
    pub fn clear(&self) {
        let mut state = lock(&self.state);
        state.sent.clear();
        state.calls.clear();
    }
}

// Cùng người nhận như module thật tính: nhóm thành viên không xét `permission` / `inherited` (không dùng tới); gửi về nhiều
// đơn vị không xét danh sách đơn vị (đó là nội dung).
fn same_recipient(old: &Recipient, new: &Recipient) -> bool {
    match (old, new) {
        (Recipient::Holders(old), Recipient::Holders(new)) if old.members && new.members => {
            old.unit == new.unit && old.below == new.below
        }
        (Recipient::HoldersAcross(old), Recipient::HoldersAcross(new)) => {
            old.members == new.members
                && old.below == new.below
                && (new.members
                    || (old.permission == new.permission && old.inherited == new.inherited))
        }
        _ => old == new,
    }
}

#[autoxide_kernel::async_trait]
impl Notifier for FakeNotifier {
    fn declare(&self, kind: NotificationKind) -> Result<(), Error> {
        lock(&self.state).kinds.push(kind.key().to_string());
        Ok(())
    }

    async fn notify(&self, tenant: TenantId, notification: Notification) -> Result<Outcome, Error> {
        let mut state = lock(&self.state);
        state.calls.push(notification.clone());
        let problems = notification.problems();
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if !state.sent.iter().any(|(of, old)| {
            *of == tenant
                && old.kind == notification.kind
                && same_recipient(&old.recipient, &notification.recipient)
                && old.dedupe_key == notification.dedupe_key
        }) {
            state.sent.push((tenant, notification));
        }
        Ok(Outcome::default())
    }
}
