//! Dữ liệu cá nhân trong module `content`.
//!
//! Tài khoản bị xoá (`privacy::USER_DELETED`): xoá hồ sơ tác giả gắn với người đó (cùng liên
//! kết của hồ sơ với các mục), bỏ trống `created_by` ở mọi bảng, cùng `review_requested_by` (ai
//! xin duyệt) và `ai_reviewed_by` (ai xác nhận đã duyệt nội dung AI — thời điểm
//! `ai_reviewed_at` vẫn giữ, nên người đọc vẫn thấy `ai_reviewed`), huỷ lịch người đó đặt. Bài và
//! trang vẫn giữ: nội dung là của site, không của người viết. Nhận lại cùng event thì kết quả
//! không đổi.
//!
//! Module đang tắt (chế độ nghỉ, bước 70 P9) vẫn xuất và gỡ như trên qua [`DormantPrivacy`]: cùng
//! hàm, chỉ không ghi event (không ai phát event của module tắt — audit / webhook của lần huỷ lịch,
//! xoá hồ sơ tác giả lúc đó bị bỏ qua, dữ liệu vẫn được gỡ đủ).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Outbox};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::author::AuthorRow;
use crate::entity::entry::EntryRow;
use crate::entity::published::PublishedRow;
use crate::entity::redirect::RedirectRow;
use crate::entity::revision::RevisionRow;
use crate::entity::schedule::ScheduleRow;
use crate::entity::translation_request::TranslationRequestRow;
use crate::service::ContentService;

#[autoxide_kernel::async_trait]
impl PersonalData for ContentService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for ContentService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        forget(event, Some(&self.outbox)).await
    }
}

/// Phần dữ liệu cá nhân của `content` khi module đang tắt (chế độ nghỉ, bước 70 P9): không cần
/// service, chỉ database của khách; không ghi event.
pub(crate) struct DormantPrivacy;

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        forget(event, None).await
    }
}

/// Hồ sơ tác giả và các mục người `user_id` tạo.
async fn export(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let db = tenant.db();
    let read = db.read();
    let authors = read
        .find::<AuthorRow>()
        .filter(AuthorRow::USER_ID.eq(Some(user_id)))
        .order_asc(AuthorRow::ID)
        .all()
        .await?;
    let entries = read
        .find::<EntryRow>()
        .filter(EntryRow::CREATED_BY.eq(Some(user_id)))
        .order_asc(EntryRow::ID)
        .all()
        .await?;
    Ok(json!({
        "authors": authors.iter().map(|author| json!({
            "id": author.id,
            "display_name": author.display_name,
            "slug": author.slug,
            "bio": author.bio,
            "website_url": author.website_url,
            "created_at": author.created_at,
        })).collect::<Vec<_>>(),
        "entries": entries.iter().map(|entry| json!({
            "id": entry.id,
            "kind": entry.kind,
            "locale": entry.locale,
            "title": entry.title,
            "status": entry.status,
            "created_at": entry.created_at,
        })).collect::<Vec<_>>(),
    }))
}

/// Tài khoản bị xoá (xem đầu file); event ghi qua `outbox` nếu có.
async fn forget(event: &Delivered, outbox: Option<&Outbox>) -> Result<(), Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(());
    };
    // Tài khoản thuộc khách của event (bước 33): chỉ gỡ dữ liệu của khách đó.
    let tenant = &event.tenant;
    // Huỷ lịch trước khi bỏ `created_by`: sau đó không còn biết lịch nào của người này.
    let canceled =
        crate::publishing::schedules::cancel_schedules_by(tenant, outbox, user_id).await?;
    // Yêu cầu dịch đang chờ của người này: huỷ (job chạy tới sẽ thấy đã xong và thôi).
    let translations = crate::ai::translate::cancel_translations_by(tenant, user_id).await?;
    let profiles = tenant
        .db()
        .read()
        .find::<AuthorRow>()
        .filter(AuthorRow::USER_ID.eq(Some(user_id)))
        .all()
        .await?;
    for profile in &profiles {
        crate::taxonomy::authors::remove_author_with(tenant, outbox, profile.id, Actor::system())
            .await?;
    }
    // Một transaction ngắn, chỉ các lệnh bỏ trống: chạy lại vẫn ra cùng kết quả.
    let transaction = tenant.db().begin_write().await?;
    let none = Option::<Uuid>::None;
    let who = Some(user_id);
    transaction
        .update::<EntryRow>()
        .set(EntryRow::CREATED_BY, none)
        .filter(EntryRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<EntryRow>()
        .set(EntryRow::REVIEW_REQUESTED_BY, none)
        .filter(EntryRow::REVIEW_REQUESTED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<PublishedRow>()
        .set(PublishedRow::AI_REVIEWED_BY, none)
        .filter(PublishedRow::AI_REVIEWED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<RevisionRow>()
        .set(RevisionRow::CREATED_BY, none)
        .filter(RevisionRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<ScheduleRow>()
        .set(ScheduleRow::CREATED_BY, none)
        // Bản chụp quyền mang ID người dùng, key và grant của họ: xoá cùng.
        .set(ScheduleRow::PRINCIPAL, None::<String>)
        .filter(ScheduleRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<RedirectRow>()
        .set(RedirectRow::CREATED_BY, none)
        .filter(RedirectRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<TranslationRequestRow>()
        .set(TranslationRequestRow::CREATED_BY, none)
        .set(TranslationRequestRow::PRINCIPAL, None::<String>)
        .filter(TranslationRequestRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, authors = profiles.len(), schedules = canceled, translations, "content of a deleted user unlinked");
    Ok(())
}
