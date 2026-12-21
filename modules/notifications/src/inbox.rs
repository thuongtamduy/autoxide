//! Hộp thư trong ứng dụng của chính người dùng: đọc theo bộ lọc (trạng thái, chưa đọc, loại,
//! nhóm, lý do nhận), đánh dấu đã đọc / xong / lưu.
//!
//! Chỉ cần đăng nhập; mọi truy vấn lọc theo người gọi (`user_id`) trên handle của khách (`tenant.db()`, tự lọc
//! `tenant_id`): không ai thấy hay sửa tin của người khác — tin không phải của mình trả 404 như tin không có.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Executor, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{Category, Reason};
use crate::entity::Inbox;
use crate::events::{InboxAllRead, InboxReceived, InboxUpdated};
use crate::service::NotificationsService;

pub(crate) fn inbox_not_found() -> Error {
    Error::not_found(
        "notifications.inbox_not_found",
        "There is no such notification in your inbox.",
    )
}

/// Which part of the inbox: `inbox` (not done), `done`, `saved` or `all`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = NotificationInboxState)]
pub(crate) enum InboxState {
    /// Chưa xong (mặc định).
    #[default]
    Inbox,
    /// Đã xong.
    Done,
    /// Đã lưu (xong hay chưa).
    Saved,
    /// Tất cả.
    All,
}

impl InboxState {
    pub(crate) const ALL: [InboxState; 4] =
        [InboxState::Inbox, InboxState::Done, InboxState::Saved, InboxState::All];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            InboxState::Inbox => "inbox",
            InboxState::Done => "done",
            InboxState::Saved => "saved",
            InboxState::All => "all",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        InboxState::ALL.into_iter().find(|state| state.as_str() == raw)
    }
}

/// Bộ lọc hộp thư như người gọi gửi lên (chuỗi thô; service kiểm).
#[derive(Debug, Clone, Default)]
pub(crate) struct InboxView {
    pub state: Option<String>,
    pub unread: bool,
    pub kind: Option<String>,
    pub category: Option<String>,
    pub reason: Option<String>,
}

/// Thay đổi trạng thái của một tin: trường `None` giữ nguyên.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct InboxChange {
    pub done: Option<bool>,
    pub saved: Option<bool>,
    pub read: Option<bool>,
}

/// Bộ lọc đã kiểm.
#[derive(Debug, Clone, Default)]
struct CheckedView {
    state: InboxState,
    unread: bool,
    kind: Option<String>,
    category: Option<Category>,
    reason: Option<Reason>,
}

/// Kiểm bộ lọc; lỗi của mọi trường gom vào `problems`.
fn check_view(view: &InboxView, problems: &mut Vec<FieldError>) -> CheckedView {
    let state = match view.state.as_deref() {
        None => InboxState::Inbox,
        Some(raw) => InboxState::parse(raw).unwrap_or_else(|| {
            problems.push(FieldError::new(
                "state",
                "invalid",
                "must be `inbox`, `done`, `saved` or `all`",
            ));
            InboxState::Inbox
        }),
    };
    let kind = view.kind.as_deref().map(str::trim).filter(|kind| !kind.is_empty());
    let category = view.category.as_deref().and_then(|raw| {
        let parsed = Category::parse(raw);
        if parsed.is_none() {
            problems.push(FieldError::new(
                "category",
                "invalid",
                "must be `security` or `transactional`",
            ));
        }
        parsed
    });
    let reason = view.reason.as_deref().and_then(|raw| {
        let parsed = Reason::parse(raw);
        if parsed.is_none() {
            problems.push(FieldError::new(
                "reason",
                "invalid",
                "must be `security`, `activity`, `assigned`, `mentioned`, `subscribed`, `role` or `manual`",
            ));
        }
        parsed
    });
    CheckedView { state, unread: view.unread, kind: kind.map(str::to_owned), category, reason }
}

/// Trạng thái của một tin mà người dùng thấy: (đã đọc, xong, lưu).
fn state(row: &Inbox) -> (bool, bool, bool) {
    (row.read_at.is_some(), row.done, row.saved)
}

/// Chủ thể (`subject`) của event một tin trong hộp thư.
fn subject(id: Uuid) -> Option<String> {
    Some(format!("notifications.inbox:{id}"))
}

impl NotificationsService {
    /// Ghi event "tin vào hộp thư" của dòng `row` vừa thêm, trong cùng transaction: client đang mở luồng SSE của
    /// người nhận thấy ngay; transaction hỏng thì không có event.
    pub(crate) async fn record_received<C: Executor>(
        &self,
        transaction: &C,
        tenant: &TenantContext,
        row: &Inbox,
    ) -> Result<(), Error> {
        let event = InboxReceived {
            recipient: row.user_id,
            id: row.id,
            kind: row.kind.clone(),
            category: row.category.clone(),
            reason: row.reason.clone(),
        };
        self.outbox.record(transaction, tenant, Actor::system(), subject(row.id), &event).await
    }

    /// Ghi event "tin đổi trạng thái" với trạng thái sau khi đổi của `row`.
    async fn record_updated<C: Executor>(
        &self,
        transaction: &C,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Inbox,
    ) -> Result<(), Error> {
        let event = InboxUpdated {
            recipient: row.user_id,
            id: row.id,
            read: row.read_at.is_some(),
            done: row.done,
            saved: row.saved,
        };
        self.outbox
            .record(transaction, tenant, Actor::from(principal), subject(row.id), &event)
            .await
    }

    /// Một trang hộp thư của người gọi, mới nhất trước. Bộ lọc mặc định (`state=inbox`) và `state=saved` có index
    /// khớp (`tenant_id`, `user_id`, `done` / `saved`, `id`); `all` dùng (`tenant_id`, `user_id`, `id`); `unread=true`
    /// với `state=inbox` dùng (`tenant_id`, `user_id`, `read_at`, `done`, `id`) trên SQLite, index `done` trên Postgres.
    pub(crate) async fn inbox(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        view: &InboxView,
        page: &PageRequest,
    ) -> Result<Page<Inbox>, Error> {
        let mut problems = Vec::new();
        let view = check_view(view, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<Inbox>().filter(Inbox::USER_ID.eq(principal.user_id()));
        select = match view.state {
            InboxState::Inbox => select.filter(Inbox::DONE.eq(false)),
            InboxState::Done => select.filter(Inbox::DONE.eq(true)),
            InboxState::Saved => select.filter(Inbox::SAVED.eq(true)),
            InboxState::All => select,
        };
        if view.unread {
            select = select.filter(Inbox::READ_AT.is_null());
        }
        if let Some(kind) = view.kind {
            select = select.filter(Inbox::KIND.eq(kind));
        }
        if let Some(category) = view.category {
            select = select.filter(Inbox::CATEGORY.eq(category.as_str().to_owned()));
        }
        if let Some(reason) = view.reason {
            select = select.filter(Inbox::REASON.eq(reason.as_str().to_owned()));
        }
        let found = select.page(Inbox::ID, page).await?;
        Ok(found.map(|row| self.with_safe_link(row)))
    }

    /// Số tin chưa đọc và chưa xong. Đếm thẳng trên index (`tenant_id`, `user_id`, `read_at`, `done`, `id`), không tra
    /// từng dòng của bảng.
    pub(crate) async fn unread_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<u64, Error> {
        let count = tenant
            .db()
            .read()
            .find::<Inbox>()
            .filter(Inbox::USER_ID.eq(principal.user_id()))
            .filter(Inbox::READ_AT.is_null())
            .filter(Inbox::DONE.eq(false))
            .count()
            .await?;
        Ok(u64::try_from(count).unwrap_or_default())
    }

    /// Đánh dấu đã đọc (gọi lại vô hại); trả dòng sau khi đổi.
    pub(crate) async fn mark_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Inbox, Error> {
        let transaction = tenant.db().begin_write().await?;
        let changed = transaction
            .update::<Inbox>()
            .set(Inbox::READ_AT, Some(Timestamp::now()))
            .filter(Inbox::ID.eq(id))
            .filter(Inbox::USER_ID.eq(principal.user_id()))
            .filter(Inbox::READ_AT.is_null())
            .exec()
            .await?;
        let row = transaction
            .find::<Inbox>()
            .filter(Inbox::ID.eq(id))
            .filter(Inbox::USER_ID.eq(principal.user_id()))
            .one()
            .await?
            .ok_or_else(inbox_not_found)?;
        // Gọi lại khi tin đã đọc: không đổi gì, không phát event.
        if changed > 0 {
            self.record_updated(&transaction, tenant, principal, &row).await?;
        }
        transaction.commit().await?;
        Ok(self.with_safe_link(row))
    }

    pub(crate) async fn mark_all_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<u64, Error> {
        let transaction = tenant.db().begin_write().await?;
        let changed = transaction
            .update::<Inbox>()
            .set(Inbox::READ_AT, Some(Timestamp::now()))
            .filter(Inbox::USER_ID.eq(principal.user_id()))
            .filter(Inbox::READ_AT.is_null())
            .exec()
            .await?;
        if changed > 0 {
            let event = InboxAllRead { recipient: principal.user_id(), changed };
            let subject = Some(format!("notifications.inbox_of:{}", principal.user_id()));
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        }
        transaction.commit().await?;
        Ok(changed)
    }

    /// Đổi trạng thái đã đọc / xong / lưu của một tin (gọi lại cùng giá trị vô hại). Đánh dấu xong cũng đánh dấu đã đọc;
    /// bỏ xong đưa tin về hộp thư chính (vẫn đã đọc).
    pub(crate) async fn update_inbox_item(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: InboxChange,
    ) -> Result<Inbox, Error> {
        let InboxChange { done, saved, read } = change;
        if done.is_none() && saved.is_none() && read.is_none() {
            return Err(Error::validation(vec![FieldError::new(
                "done",
                "required",
                "send at least one of `done`, `saved` or `read`",
            )]));
        }
        let user = principal.user_id();
        let at = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        // Trạng thái người dùng thấy (đọc / xong / lưu) trước khi đổi: không đổi gì (gọi lại cùng giá trị, hay
        // `read=false` rồi `done=true` trên tin đã đọc và xong) thì không phát event.
        let before = transaction
            .find::<Inbox>()
            .filter(Inbox::ID.eq(id))
            .filter(Inbox::USER_ID.eq(user))
            .one()
            .await?
            .ok_or_else(inbox_not_found)?;
        // Đã đọc / chưa đọc trước: `done = true` vẫn đánh dấu đã đọc bên dưới.
        match read {
            Some(true) => {
                transaction
                    .update::<Inbox>()
                    .set(Inbox::READ_AT, Some(at))
                    .filter(Inbox::ID.eq(id))
                    .filter(Inbox::USER_ID.eq(user))
                    .filter(Inbox::READ_AT.is_null())
                    .exec()
                    .await?;
            }
            Some(false) => {
                transaction
                    .update::<Inbox>()
                    .set(Inbox::READ_AT, None)
                    .filter(Inbox::ID.eq(id))
                    .filter(Inbox::USER_ID.eq(user))
                    .filter(Inbox::READ_AT.is_not_null())
                    .exec()
                    .await?;
            }
            None => {}
        }
        match done {
            // Chỉ đổi dòng chưa xong: gọi lại không dời `done_at` (hạn dọn tính từ lần đánh dấu đầu).
            Some(true) => {
                transaction
                    .update::<Inbox>()
                    .set(Inbox::DONE, true)
                    .set(Inbox::DONE_AT, Some(at))
                    .filter(Inbox::ID.eq(id))
                    .filter(Inbox::USER_ID.eq(user))
                    .filter(Inbox::DONE.eq(false))
                    .exec()
                    .await?;
                transaction
                    .update::<Inbox>()
                    .set(Inbox::READ_AT, Some(at))
                    .filter(Inbox::ID.eq(id))
                    .filter(Inbox::USER_ID.eq(user))
                    .filter(Inbox::READ_AT.is_null())
                    .exec()
                    .await?;
            }
            Some(false) => {
                transaction
                    .update::<Inbox>()
                    .set(Inbox::DONE, false)
                    .set(Inbox::DONE_AT, None)
                    .filter(Inbox::ID.eq(id))
                    .filter(Inbox::USER_ID.eq(user))
                    .filter(Inbox::DONE.eq(true))
                    .exec()
                    .await?;
            }
            None => {}
        }
        if let Some(saved) = saved {
            transaction
                .update::<Inbox>()
                .set(Inbox::SAVED, saved)
                .filter(Inbox::ID.eq(id))
                .filter(Inbox::USER_ID.eq(user))
                .filter(Inbox::SAVED.ne(saved))
                .exec()
                .await?;
            // Bỏ lưu một tin đã xong: hạn 90 ngày tính lại từ lúc bỏ lưu, để tin không bị xoá ngay ở lần dọn kế.
            if !saved && done != Some(true) {
                transaction
                    .update::<Inbox>()
                    .set(Inbox::DONE_AT, Some(at))
                    .filter(Inbox::ID.eq(id))
                    .filter(Inbox::USER_ID.eq(user))
                    .filter(Inbox::DONE.eq(true))
                    .exec()
                    .await?;
            }
        }
        let row = transaction
            .find::<Inbox>()
            .filter(Inbox::ID.eq(id))
            .filter(Inbox::USER_ID.eq(user))
            .one()
            .await?
            .ok_or_else(inbox_not_found)?;
        if state(&before) != state(&row) {
            self.record_updated(&transaction, tenant, principal, &row).await?;
        }
        transaction.commit().await?;
        Ok(self.with_safe_link(row))
    }

    /// Tin lưu trước khi luật link siết có thể mang link không còn hợp lệ (vd `/\evil.com`): bỏ link đó khi trả ra, để
    /// giao diện không điều hướng theo.
    fn with_safe_link(&self, mut row: Inbox) -> Inbox {
        if row.link.as_deref().is_some_and(|link| !self.links.valid(link)) {
            row.link = None;
        }
        row
    }
}
