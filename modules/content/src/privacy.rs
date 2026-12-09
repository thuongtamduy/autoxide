//! Dữ liệu cá nhân trong module `content`.
//!
//! Tài khoản bị xoá (`privacy::USER_DELETED`): xoá hồ sơ tác giả gắn với người đó (cùng liên
//! kết của hồ sơ với các mục), bỏ trống `created_by` ở mọi bảng, cùng `review_requested_by` (ai
//! xin duyệt) và `ai_reviewed_by` (ai xác nhận đã duyệt nội dung AI — thời điểm
//! `ai_reviewed_at` vẫn giữ, nên người đọc vẫn thấy `ai_reviewed`), huỷ lịch người đó đặt, nhả khoá sửa họ giữ.
//! Việc AI họ xin (lượt trang AI, bộ nháp chiến dịch): xoá bản chụp quyền, người yêu cầu thành "không ai" (UUID
//! rỗng, cột bắt buộc; API trả `requested_by: null`), việc còn chờ kết thúc `content.ai_requester_gone`. Bài và
//! trang vẫn giữ: nội dung là của site, không của người viết. Nhận lại cùng event thì kết quả
//! không đổi. Module đang bật xếp thêm một lượt xoá lần hai sau 30 phút ([`FORGET_AGAIN`]) cho dòng ghi muộn.
//!
//! Module đang tắt (chế độ nghỉ, bước 70 P9) vẫn xuất và gỡ như trên qua [`DormantPrivacy`]: cùng
//! hàm, chỉ không ghi event (không ai phát event của module tắt — audit / webhook của lần huỷ lịch,
//! xoá hồ sơ tác giả lúc đó bị bỏ qua, dữ liệu vẫn được gỡ đủ).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Outbox};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::ai_turn::AiTurnRow;
use crate::entity::author::AuthorRow;
use crate::entity::banner::BannerRow;
use crate::entity::campaign_draft::CampaignDraftRow;
use crate::entity::content_type::ContentTypeRow;
use crate::entity::edit_lock::EditLockRow;
use crate::entity::entry::EntryRow;
use crate::entity::page_template::PageTemplateRow;
use crate::entity::published::PublishedRow;
use crate::entity::redirect::RedirectRow;
use crate::entity::revision::RevisionRow;
use crate::entity::schedule::ScheduleRow;
use crate::entity::shared_section::SharedSectionRow;
use crate::entity::site_health::SiteHealthRow;
use crate::entity::site_region::SiteRegionRow;
use crate::entity::theme::ThemeRow;
use crate::entity::theme_variant::ThemeVariantRow;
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
        forget(event, Some(&self.outbox), Some(&self.jobs)).await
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
        forget(event, None, None).await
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

/// Tài khoản bị xoá (xem đầu file); event ghi qua `outbox` nếu có. `again`: hàng job của module đang bật — xếp lượt
/// xoá lần hai ([`FORGET_AGAIN`]).
async fn forget(
    event: &Delivered,
    outbox: Option<&Outbox>,
    again: Option<&JobQueue>,
) -> Result<(), Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(());
    };
    // Tài khoản thuộc khách của event (bước 33): chỉ gỡ dữ liệu của khách đó.
    forget_user(&event.tenant, user_id, outbox, again).await
}

/// Lượt xoá lần hai, [`AGAIN_AFTER`] sau việc xoá tài khoản: chạy lại cùng phần gỡ (chạy lại không đổi kết quả) để bỏ
/// ID người đã xoá khỏi dòng mà việc đang chạy lúc đó ghi muộn — job AI đã qua lần kiểm lại cuối, hay chết giữa chừng
/// trước khi kết thúc bộ nháp (không ai dọn nháp nó đã tạo).
///
/// Payload của job giữ ID người đã xoá tới khi hàng job dọn job đã xong (7 ngày sau): cần cho chính việc xoá. Module bị
/// tắt trước khi job tới hạn thì job chờ tới khi module bật lại (kernel chỉ chạy job theo lịch của module tắt).
pub(crate) const FORGET_AGAIN: &str = "content.forget_again";
const AGAIN_AFTER: autoxide_kernel::time::Duration = autoxide_kernel::time::Duration::from_mins(30);

/// Hạn chạy của mỗi job AI của module (dựng trang, bộ nháp chiến dịch, dịch). Ràng buộc: job AI đang chạy lúc xoá tài
/// khoản phải xong (hay bị dừng, rồi worker khác thấy sau hạn giữ ≤ 5 phút) trước lượt xoá lần hai — kiểm lúc biên
/// dịch ngay dưới; job AI mới phải đăng ký với hạn này.
pub(crate) const AI_JOB_LIMIT: std::time::Duration = std::time::Duration::from_secs(270);
const _: () = assert!(
    AI_JOB_LIMIT.as_secs() + 5 * 60 < AGAIN_AFTER.as_secs().unsigned_abs(),
    "an AI job must end before the second pass of an account deletion (`AGAIN_AFTER`)"
);

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ForgetAgain {
    pub user_id: Uuid,
}

impl Job for ForgetAgain {
    const KIND: &'static str = FORGET_AGAIN;
}

/// Bộ chạy lượt xoá lần hai (job của khách).
pub(crate) struct ForgetAgainRunner(pub std::sync::Arc<ContentService>);

/// Khách và người của một job lượt xoá lần hai.
fn again_input(job: &JobContext) -> Result<(&TenantContext, Uuid), Error> {
    let tenant = job
        .tenant
        .as_ref()
        .ok_or_else(|| Error::internal("a content forget job must belong to a tenant"))?;
    let input: ForgetAgain = serde_json::from_value(job.payload.clone())
        .map_err(|error| Error::internal(format!("content forget job payload: {error}")))?;
    Ok((tenant, input.user_id))
}

#[autoxide_kernel::async_trait]
impl JobHandler for ForgetAgainRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (tenant, user_id) = again_input(job)?;
        forget_user(tenant, user_id, Some(&self.0.outbox), None).await
    }
}

/// Phần gỡ của [`forget`] cho người `user_id` của khách `tenant`.
async fn forget_user(
    tenant: &TenantContext,
    user_id: Uuid,
    outbox: Option<&Outbox>,
    again: Option<&JobQueue>,
) -> Result<(), Error> {
    // Huỷ lịch trước khi bỏ `created_by`: sau đó không còn biết lịch nào của người này.
    let canceled =
        crate::publishing::schedules::cancel_schedules_by(tenant, outbox, user_id).await?;
    // Yêu cầu dịch đang chờ của người này: huỷ (job chạy tới sẽ thấy đã xong và thôi).
    let translations = crate::ai::translate::cancel_translations_by(tenant, user_id).await?;
    // Bản vừa commit: danh sách quyết hồ sơ nào bị xoá.
    let profiles = tenant
        .db()
        .read_latest()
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
    // Việc AI trước: câu này chờ job đang ghi bản nháp cho người này (job khoá dòng lượt / bộ nháp), nên các câu bỏ
    // trống bên dưới thấy cả dòng job vừa ghi (Postgres đọc bản đã commit mới nhất ở mỗi câu).
    forget_ai_requests(&transaction, user_id).await?;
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
    // Ai xác nhận đã duyệt nội dung AI, ghi sẵn trên lịch đăng (lịch đã huỷ ở trên vẫn giữ dòng).
    transaction
        .update::<ScheduleRow>()
        .set(ScheduleRow::AI_REVIEWED_BY, none)
        .filter(ScheduleRow::AI_REVIEWED_BY.eq(who))
        .exec()
        .await?;
    forget_creator(&transaction, user_id).await?;
    if let Some(jobs) = again {
        // Một lần cho mỗi người (event giao lại không xếp thêm).
        let options = EnqueueOptions::default()
            .run_at(crate::service::now() + AGAIN_AFTER)
            .unique_key(format!("{FORGET_AGAIN}:{user_id}"));
        jobs.enqueue(&transaction, tenant, &ForgetAgain { user_id }, options).await?;
    }
    transaction.delete::<EditLockRow>().filter(EditLockRow::USER_ID.eq(user_id)).exec().await?;
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, authors = profiles.len(), schedules = canceled, translations, "content of a deleted user unlinked");
    Ok(())
}

/// Người tạo / người sửa gần nhất của các bảng còn lại (banner, giao diện, vùng website, kiểm website, loại nội
/// dung, khu dùng chung, trang mẫu): bỏ trống.
async fn forget_creator(
    transaction: &autoxide_kernel::db::TenantTx,
    user_id: Uuid,
) -> Result<(), Error> {
    let none = Option::<Uuid>::None;
    let who = Some(user_id);
    transaction
        .update::<BannerRow>()
        .set(BannerRow::CREATED_BY, none)
        .filter(BannerRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<ThemeVariantRow>()
        .set(ThemeVariantRow::CREATED_BY, none)
        .filter(ThemeVariantRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<ThemeVariantRow>()
        .set(ThemeVariantRow::UPDATED_BY, none)
        .filter(ThemeVariantRow::UPDATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<ThemeRow>()
        .set(ThemeRow::UPDATED_BY, none)
        .filter(ThemeRow::UPDATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<SiteRegionRow>()
        .set(SiteRegionRow::UPDATED_BY, none)
        .filter(SiteRegionRow::UPDATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<SiteHealthRow>()
        .set(SiteHealthRow::CHECKED_BY, none)
        .filter(SiteHealthRow::CHECKED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<ContentTypeRow>()
        .set(ContentTypeRow::CREATED_BY, none)
        .filter(ContentTypeRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<SharedSectionRow>()
        .set(SharedSectionRow::CREATED_BY, none)
        .filter(SharedSectionRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<PageTemplateRow>()
        .set(PageTemplateRow::CREATED_BY, none)
        .filter(PageTemplateRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    Ok(())
}

/// Việc AI người `user_id` xin (xem đầu file). Việc còn chờ kết thúc trước (job chạy tới thấy không còn `queued` thì
/// thôi), rồi bản chụp quyền và người yêu cầu được xoá ở mọi dòng của họ. Bộ nháp chiến dịch trước lượt AI: cùng thứ
/// tự khoá với [`still_queued`].
async fn forget_ai_requests(
    transaction: &autoxide_kernel::db::TenantTx,
    user_id: Uuid,
) -> Result<(), Error> {
    let gone = Some("content.ai_requester_gone".to_owned());
    let at = Some(crate::service::now());
    transaction
        .update::<CampaignDraftRow>()
        .set(CampaignDraftRow::STATUS, "failed".to_owned())
        .set(CampaignDraftRow::ERROR_CODE, gone.clone())
        .set(CampaignDraftRow::FINISHED_AT, at)
        .filter(CampaignDraftRow::REQUESTED_BY.eq(user_id))
        .filter(CampaignDraftRow::STATUS.eq("queued".to_owned()))
        .exec()
        .await?;
    transaction
        .update::<CampaignDraftRow>()
        .set(CampaignDraftRow::PRINCIPAL, String::new())
        .set(CampaignDraftRow::REQUESTED_BY, Uuid::nil())
        .filter(CampaignDraftRow::REQUESTED_BY.eq(user_id))
        .exec()
        .await?;
    transaction
        .update::<AiTurnRow>()
        .set(AiTurnRow::STATUS, "failed".to_owned())
        .set(AiTurnRow::ERROR_CODE, gone)
        .set(AiTurnRow::FINISHED_AT, at)
        .filter(AiTurnRow::REQUESTED_BY.eq(user_id))
        .filter(AiTurnRow::STATUS.eq("queued".to_owned()))
        .exec()
        .await?;
    transaction
        .update::<AiTurnRow>()
        .set(AiTurnRow::PRINCIPAL, String::new())
        .set(AiTurnRow::REQUESTED_BY, Uuid::nil())
        .filter(AiTurnRow::REQUESTED_BY.eq(user_id))
        .exec()
        .await?;
    Ok(())
}

/// Bộ nháp chiến dịch `row` còn chờ (khoá dòng trong `transaction`). Không còn — việc xoá tài khoản người yêu cầu đã
/// kết thúc nó: bỏ ID người đó khỏi các nháp lượt này vừa tạo trong module (trang và revision của nó, lượt AI dựng
/// trang, banner) rồi trả `false`. Thư nháp nằm ở module `newsletter`, do việc xoá tài khoản của module đó lo.
///
/// Thứ tự khoá như [`forget`] (không vòng chờ khi việc xoá chạy song song): bộ nháp → lượt AI → mục → revision →
/// banner.
pub(crate) async fn still_queued(
    transaction: &autoxide_kernel::db::TenantTx,
    row: &CampaignDraftRow,
    results: &[crate::ai::campaign::ChannelResult],
) -> Result<bool, Error> {
    let queued = transaction
        .find::<CampaignDraftRow>()
        .for_update()
        .filter(CampaignDraftRow::ID.eq(row.id))
        .filter(CampaignDraftRow::STATUS.eq("queued".to_owned()))
        .one()
        .await?;
    if queued.is_some() {
        return Ok(true);
    }
    let (none, who) = (Option::<Uuid>::None, Some(row.requested_by));
    let made = |kind: &str| -> Vec<Uuid> {
        results
            .iter()
            .filter(|result| result.kind.as_deref() == Some(kind))
            .filter_map(|result| result.id)
            .collect()
    };
    let turns: Vec<Uuid> = results.iter().filter_map(|result| result.turn_id).collect();
    transaction
        .update::<AiTurnRow>()
        .set(AiTurnRow::STATUS, "failed".to_owned())
        .set(AiTurnRow::ERROR_CODE, Some("content.ai_requester_gone".to_owned()))
        .set(AiTurnRow::FINISHED_AT, Some(crate::service::now()))
        .filter(AiTurnRow::ID.is_in(turns.clone()))
        .filter(AiTurnRow::STATUS.eq("queued".to_owned()))
        .exec()
        .await?;
    transaction
        .update::<AiTurnRow>()
        .set(AiTurnRow::PRINCIPAL, String::new())
        .set(AiTurnRow::REQUESTED_BY, Uuid::nil())
        .filter(AiTurnRow::ID.is_in(turns))
        .exec()
        .await?;
    let entries = made(crate::resource::ENTRY);
    transaction
        .update::<EntryRow>()
        .set(EntryRow::CREATED_BY, none)
        .filter(EntryRow::ID.is_in(entries.clone()))
        .filter(EntryRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<RevisionRow>()
        .set(RevisionRow::CREATED_BY, none)
        .filter(RevisionRow::ENTRY_ID.is_in(entries))
        .filter(RevisionRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    transaction
        .update::<BannerRow>()
        .set(BannerRow::CREATED_BY, none)
        .filter(BannerRow::ID.is_in(made("content.banner")))
        .filter(BannerRow::CREATED_BY.eq(who))
        .exec()
        .await?;
    Ok(false)
}
