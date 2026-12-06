//! Kiểm duyệt (quản trị viên, tool MCP): hàng chờ có lọc và tìm không dấu, đổi trạng thái (duyệt,
//! từ chối, spam, giữ lại), xoá hẳn, cấm / bỏ cấm, xuất / xoá theo email. Mọi thao tác ghi event
//! (module `audit` ghi lại: ai, lúc nào, làm gì — phục vụ yêu cầu gỡ trong 24 giờ của Nghị định
//! 147/2024 nếu áp dụng). Event không mang chữ hay email.

pub(crate) mod reports;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Cond;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{ban, comment, report, subscription};
use crate::events;
use crate::permissions::{
    COMMENTS_EXPORT, COMMENTS_MANAGE, COMMENTS_MODERATE, COMMENTS_READ, COMMENTS_READ_PERSONAL,
};
use crate::posting::authoring::{Deletion, soft_delete, update_if_unchanged};
use crate::service::{
    Comment, CommentsService, Status, comment_not_found, now, shift_counts, summary,
};
use autoxide_kernel::event::Change;

/// Bộ lọc hàng chờ.
#[derive(Debug, Clone, Default)]
pub(crate) struct QueueFilter {
    /// `None`: `pending` (hàng chờ duyệt).
    pub status: Option<Status>,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    /// Chữ hay tên chứa chuỗi này (không phân biệt hoa thường, dấu).
    pub search: Option<String>,
    /// Chỉ bình luận gốc chưa có trả lời đang hiện (câu hỏi chưa trả lời).
    pub unanswered: bool,
}

/// Một lệnh cấm mới.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewBan {
    /// `user`, `email` hoặc `ip`.
    pub kind: String,
    pub value: String,
    pub reason: String,
    pub until: Option<Timestamp>,
}

/// Bộ lọc danh sách lệnh cấm.
#[derive(Debug, Clone, Default)]
pub(crate) struct BanFilter {
    pub kind: Option<String>,
    /// Chỉ lệnh còn hiệu lực.
    pub active: bool,
}

/// Mọi thứ module giữ về một email.
#[derive(Debug, Clone)]
pub(crate) struct EmailData {
    pub comments: Vec<Comment>,
    pub subscriptions: Vec<subscription::Model>,
    pub bans: Vec<ban::Model>,
}

fn deleted_by_author() -> Error {
    Error::conflict(
        "comments.deleted",
        "This comment was deleted; its status cannot change. Delete it for good if needed.",
    )
}

fn ban_not_found(id: Uuid) -> Error {
    Error::not_found("comments.ban_not_found", "No ban has the id `{id}`.").with_param("id", id)
}

pub(crate) const BAN_KINDS: &str = "`user`, `email`, `ip`";

impl CommentsService {
    /// Một trang của hàng chờ (mặc định `pending`), mới trước. Cần `comments.read`.
    pub(crate) async fn queue(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &QueueFilter,
        page: &PageRequest,
    ) -> Result<Page<Comment>, Error> {
        principal.require(&COMMENTS_READ)?;
        let status = filter.status.unwrap_or(Status::Pending);
        let read = tenant.db().read();
        let mut select = read
            .find::<comment::Model>()
            .filter(comment::Model::STATUS.eq(status.as_str().to_owned()));
        if let Some(kind) = filter.target_type.as_deref().filter(|kind| !kind.is_empty()) {
            select = select.filter(comment::Model::TARGET_TYPE.eq(kind.to_owned()));
        }
        if let Some(id) = filter.target_id.as_deref().filter(|id| !id.is_empty()) {
            select = select.filter(comment::Model::TARGET_ID.eq(id.to_owned()));
        }
        if filter.unanswered {
            select = select
                .filter(comment::Model::DEPTH.eq(0))
                .filter(comment::Model::REPLY_COUNT.eq(0));
        }
        if let Some(search) = filter.search.as_deref().filter(|search| !search.trim().is_empty()) {
            // Cột lưu dạng `search::fold` (chữ thường, bỏ dấu): so chuỗi tìm cùng dạng.
            select = select.filter(
                comment::Model::SEARCH_KEY
                    .contains(&autoxide_kernel::unstable::search::fold(search)),
            );
        }
        let Page { data, pagination } = select.page(comment::Model::ID, page).await?;
        let data = self.named(tenant, data).await?;
        Ok(Page {
            data: data
                .into_iter()
                .map(|found| shown(principal, found))
                .collect::<Result<_, _>>()?,
            pagination,
        })
    }

    /// Bình luận `id`, mọi trạng thái. Cần `comments.read`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Comment, Error> {
        principal.require(&COMMENTS_READ)?;
        shown(principal, self.find_named(tenant, id).await?)
    }

    /// Đổi trạng thái bình luận `id`: `published` (duyệt / khôi phục), `rejected`, `spam`,
    /// `pending` (giữ lại). Cần `comments.moderate`. `expected`: phiên bản đã đọc (`If-Match`).
    pub(crate) async fn set_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        to: Status,
        expected: Option<Timestamp>,
    ) -> Result<Comment, Error> {
        principal.require(&COMMENTS_MODERATE)?;
        // Có quyền mà phiên cần xác nhận lại: báo TRƯỚC khi ghi (sau commit mới báo thì client gọi lại sẽ ghi hai lần).
        principal.sees_personal(&COMMENTS_READ_PERSONAL)?;
        if to == Status::Deleted {
            return Err(Error::validation(vec![FieldError::new(
                "status",
                "invalid",
                "must be `published`, `rejected`, `spam` or `pending`; delete with `DELETE`",
            )]));
        }
        let before = self.find(tenant, id).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let from = Status::of(&before);
        if from == Status::Deleted {
            return Err(deleted_by_author());
        }
        if before.restricted_status.is_some() {
            return Err(crate::restriction::restricted());
        }
        if from == to {
            return shown(principal, self.find_named(tenant, id).await?);
        }
        let now = now();
        let mut row = before.clone();
        row.status = to.as_str().to_owned();
        row.updated_at = now;
        match to {
            Status::Published => {
                row.hold_reason = None;
                if before.published_at.is_none() {
                    row.published_at = Some(now);
                }
            }
            Status::Pending => row.hold_reason = Some("moderation".to_owned()),
            _ => {}
        }
        let transaction = tenant.db().begin_write().await?;
        let after = update_if_unchanged(&transaction, row, &before).await?;
        shift_counts(&transaction, &after, Some(from), Some(to)).await?;
        let actor = Actor::from(principal);
        let subject = events::comment_subject(id);
        let change = Change::updated(summary(&before), summary(&after));
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                subject.clone(),
                &events::CommentStatusChanged(change),
            )
            .await?;
        if to == Status::Published {
            let change = Change::updated(summary(&before), summary(&after));
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::CommentPublished(change))
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(comment_id = %id, from = from.as_str(), to = to.as_str(), "comment moderated");
        let found = self.named(tenant, vec![after]).await?.into_iter().next();
        shown(principal, found.ok_or_else(|| comment_not_found(id))?)
    }

    /// Xoá hẳn bình luận `id` (bình luận gốc: cả luồng). Cần `comments.moderate`. Trả số bình
    /// luận đã xoá.
    pub(crate) async fn hard_delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<u64, Error> {
        principal.require(&COMMENTS_MODERATE)?;
        let row = self.find(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá (`FOR UPDATE` trên Postgres; SQLite chỉ một transaction ghi một lúc) rồi mới đọc
        // trạng thái để đổi số đếm — không đổi số đếm theo trạng thái cũ khi ai đó vừa duyệt /
        // giữ lại một bình luận trong luồng. Thứ tự khoá như mọi lệnh ghi khác (trả lời → gốc →
        // đích, xem `shift_counts`): trước các trả lời đang có, rồi bình luận gốc — trả lời mới
        // phải khoá gốc trước khi được lưu (`post`), nên sau bước này không còn trả lời mới nào
        // chen vào; cuối cùng đọc lại cả luồng (có cả trả lời vừa lưu trước khi gốc bị khoá).
        let thread = || {
            transaction.find::<comment::Model>().for_update().filter(comment::Model::ROOT_ID.eq(id))
        };
        let rows = if row.depth == 0 {
            thread().filter(comment::Model::ID.ne(id)).order_asc(comment::Model::ID).all().await?;
            if transaction
                .find::<comment::Model>()
                .for_update()
                .filter(comment::Model::ID.eq(id))
                .one()
                .await?
                .is_none()
            {
                return Err(comment_not_found(id));
            }
            thread().order_asc(comment::Model::ID).all().await?
        } else {
            transaction
                .find::<comment::Model>()
                .for_update()
                .filter(comment::Model::ID.eq(id))
                .all()
                .await?
        };
        if rows.is_empty() {
            return Err(comment_not_found(id));
        }
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        for found in &rows {
            shift_counts(&transaction, found, Some(Status::of(found)), None).await?;
            self.tokens.forget(&transaction, tenant, &found.id.to_string()).await?;
        }
        transaction
            .delete::<report::Model>()
            .filter(report::Model::COMMENT_ID.is_in(ids.clone()))
            .exec()
            .await?;
        transaction
            .delete::<subscription::Model>()
            .filter(subscription::Model::COMMENT_ID.is_in(ids.clone()))
            .exec()
            .await?;
        let deleted = transaction
            .delete::<comment::Model>()
            .filter(comment::Model::ID.is_in(ids))
            .exec()
            .await?;
        let change = events::CommentDeletedSnapshot {
            before: summary(&row),
            after: events::CommentDeletedAfter { hard: true, count: Some(deleted), summary: None },
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::comment_subject(id),
                &events::CommentDeleted(change),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(comment_id = %id, count = deleted, "comment deleted for good");
        Ok(deleted)
    }

    /// Một trang lệnh cấm, mới trước. Cần `comments.manage`.
    pub(crate) async fn bans(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &BanFilter,
        page: &PageRequest,
    ) -> Result<Page<ban::Model>, Error> {
        principal.require(&COMMENTS_MANAGE)?;
        let read = tenant.db().read();
        let mut select = read.find::<ban::Model>();
        if let Some(kind) = filter.kind.as_deref() {
            select = select.filter(ban::Model::KIND.eq(kind.to_owned()));
        }
        if filter.active {
            select = select.filter(
                Cond::any()
                    .with(ban::Model::UNTIL.is_null())
                    .with(ban::Model::UNTIL.gt(Some(now()))),
            );
        }
        let Page { data, pagination } = select.page(ban::Model::ID, page).await?;
        let personal = principal.sees_personal(&COMMENTS_READ_PERSONAL)?;
        let data = data
            .into_iter()
            .map(|mut row| {
                if row.kind == "email" && !personal {
                    row.value = autoxide_kernel::privacy::mask_email(&row.value);
                }
                if row.kind == "ip" && !personal {
                    row.value = autoxide_kernel::privacy::MASK.to_owned();
                }
                row
            })
            .collect();
        Ok(Page { data, pagination })
    }

    /// Cấm một người bình luận. Cần `comments.manage`.
    pub(crate) async fn ban(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewBan,
    ) -> Result<ban::Model, Error> {
        principal.require(&COMMENTS_MANAGE)?;
        let mut problems = Vec::new();
        let raw = input.value.trim();
        let value = match input.kind.as_str() {
            "user" => match raw.parse::<Uuid>() {
                Ok(id) => Some(id.to_string()),
                Err(_) => {
                    problems.push(FieldError::new("value", "invalid", "must be a user id"));
                    None
                }
            },
            "email" => autoxide_kernel::unstable::email::checked(raw, "value", &mut problems),
            "ip" => {
                let valid = (1..=64).contains(&raw.len())
                    && raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                if !valid {
                    problems.push(FieldError::new(
                        "value",
                        "invalid",
                        "must be the `ip_fingerprint` of a comment",
                    ));
                }
                valid.then(|| raw.to_owned())
            }
            _ => {
                problems.push(
                    FieldError::new("kind", "invalid", "must be one of {ban_kinds}")
                        .with_param("ban_kinds", BAN_KINDS),
                );
                None
            }
        };
        let reason = input.reason.trim().to_owned();
        if reason.is_empty() || reason.chars().count() > 500 {
            problems.push(FieldError::new("reason", "length", "must be 1 to 500 characters long"));
        }
        let now = now();
        if input.until.is_some_and(|until| until <= now) {
            problems.push(FieldError::new("until", "invalid", "must be in the future"));
        }
        let Some(value) = value.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let transaction = tenant.db().begin_write().await?;
        let row = ban::Model {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            kind: input.kind,
            value,
            reason,
            until: input.until,
            created_by: Some(principal.user_id()),
            created_at: now,
        };
        transaction.insert(row.clone()).exec().await?;
        let change = Change::created(ban_summary(&row));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::ban_subject(row.id),
                &events::BanCreated(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Bỏ lệnh cấm `id`. Cần `comments.manage`.
    pub(crate) async fn unban(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&COMMENTS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<ban::Model>()
            .filter(ban::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| ban_not_found(id))?;
        transaction.delete::<ban::Model>().filter(ban::Model::ID.eq(id)).exec().await?;
        let change = Change::deleted(ban_summary(&row));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::ban_subject(id),
                &events::BanDeleted(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Mọi thứ module giữ về `email` (yêu cầu xuất của chủ dữ liệu). Cần `comments.export`.
    pub(crate) async fn email_data(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<EmailData, Error> {
        principal.require(&COMMENTS_EXPORT)?;
        let email = checked_email(email)?;
        let mut rows = tenant
            .db()
            .read()
            .find::<comment::Model>()
            .filter(comment::Model::AUTHOR_EMAIL.eq(Some(email.clone())))
            .all()
            .await?;
        rows.sort_by_key(|row| row.id);
        let subscriptions = tenant
            .db()
            .read()
            .find::<subscription::Model>()
            .filter(subscription::Model::EMAIL.eq(email.as_str().to_owned()))
            .all()
            .await?;
        let bans = tenant
            .db()
            .read()
            .find::<ban::Model>()
            .filter(ban::Model::KIND.eq("email".to_owned()))
            .filter(ban::Model::VALUE.eq(email.as_str().to_owned()))
            .all()
            .await?;
        Ok(EmailData { comments: self.named(tenant, rows).await?, subscriptions, bans })
    }

    /// Xoá dữ liệu của `email` (yêu cầu xoá của chủ dữ liệu): mọi bình luận viết với email này
    /// bị xoá mềm (chữ, tên, email, dấu vết IP; chỗ trong luồng giữ lại), mọi dòng theo dõi bị
    /// xoá. Lệnh cấm theo email GIỮ LẠI (để còn chặn được; người cài bỏ bằng `DELETE /bans/{id}`).
    /// Cần `comments.export`. Trả số bình luận đã xoá.
    pub(crate) async fn erase_email(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<u64, Error> {
        principal.require(&COMMENTS_EXPORT)?;
        let email = checked_email(email)?;
        let transaction = tenant.db().begin_write().await?;
        let rows = transaction
            .find::<comment::Model>()
            .filter(comment::Model::AUTHOR_EMAIL.eq(Some(email.clone())))
            .all()
            .await?;
        let mut ids = Vec::new();
        for row in &rows {
            soft_delete(
                &self.tokens,
                Some(&self.outbox),
                &transaction,
                tenant,
                row,
                Deletion::Erased,
            )
            .await?;
            ids.push(row.id);
        }
        let follows = transaction
            .delete::<subscription::Model>()
            .filter(subscription::Model::EMAIL.eq(email.as_str().to_owned()))
            .exec()
            .await?;
        if !ids.is_empty() || follows > 0 {
            let change = events::ErasedSnapshot {
                before: events::ErasedComments {
                    count: ids.len(),
                    comment_ids: ids.clone(),
                    subscriptions: Some(follows),
                    reason: None,
                },
            };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::from(principal),
                    None,
                    &events::CommentsErased(change),
                )
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(count = ids.len(), "comments of an email address erased");
        Ok(ids.len() as u64)
    }
}

/// Tóm tắt lệnh cấm cho event: không có giá trị (email, dấu vết IP).
fn ban_summary(row: &ban::Model) -> events::BanSummary {
    events::BanSummary { id: row.id, kind: row.kind.clone(), until: row.until }
}

/// Email của yêu cầu xuất / xoá, đã chuẩn hoá; sai dạng thì 422.
fn checked_email(email: &str) -> Result<String, Error> {
    let mut problems = Vec::new();
    autoxide_kernel::unstable::email::checked(email, "email", &mut problems)
        .ok_or_else(|| Error::validation(problems))
}

/// Bình luận cho người xem quản trị `principal` (bước 54 P8): thiếu `comments.read_personal` thì email người viết bị che
/// — ở service, nên REST và tool MCP như nhau. Người viết luôn thấy email của chính mình.
/// Có quyền mà phiên cần xác nhận lại (step-up): lỗi `step_up_required`, không che lặng lẽ.
pub(crate) fn shown(principal: &Principal, mut found: Comment) -> Result<Comment, Error> {
    let own = found.row.user_id.is_some_and(|user| user == principal.user_id());
    if !own && !principal.sees_personal(&COMMENTS_READ_PERSONAL)? {
        found.masked = found.row.author_email.is_some() || found.row.ip_fingerprint.is_some();
        found.row.author_email =
            found.row.author_email.as_deref().map(autoxide_kernel::privacy::mask_email);
        // Vân tay mạng (băm khối IP) như ở `forms`: thiếu quyền thì che.
        found.row.ip_fingerprint =
            found.row.ip_fingerprint.as_ref().map(|_| autoxide_kernel::privacy::MASK.to_owned());
    }
    Ok(found)
}
