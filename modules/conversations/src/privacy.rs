//! Dữ liệu cá nhân trong tin nhắn (Luật 91/2025/QH15; NĐ 356/2025 — cần đối chiếu văn bản gốc):
//!
//! - bản xuất cho người dùng: các cuộc trò chuyện của người đó và tin người đó viết;
//! - xoá tài khoản (`privacy::USER_DELETED`): ẩn danh hoá phía người mua — bỏ nội dung và ảnh của tin
//!   người đó viết, bỏ liên kết cuộc trò chuyện với tài khoản, đóng cuộc đang mở; xoá chặn, con trỏ
//!   đọc; báo vi phạm giữ lại nhưng bỏ người báo. Nhận lại event cũng không sao: lần sau không còn gì
//!   để đổi;
//! - hạn lưu: job `conversations.purge` mỗi ngày xoá cuộc trò chuyện có tin cuối quá
//!   `AUTOXIDE_CONVERSATIONS_RETENTION_DAYS` ngày, cùng tin, con trỏ đọc, báo vi phạm, yêu cầu gọi lại và cuộc gọi
//!   của nó (cuộc gọi còn bản ghi: để job dọn bản ghi xoá bản ghi trước, rồi dòng).
//!
//! Bảng giới hạn `conversations_throttle` không dọn ở đây: kernel dọn mỗi giờ dòng có cửa sổ bắt đầu quá 25 giờ. Dọn
//! sớm hơn (trước đây: sau một giờ) xoá luôn bộ đếm "số cuộc gọi mỗi ngày" (cửa sổ 24 giờ), người mua lại được gọi
//! thêm trọn hạn mức sau mỗi lần job chạy.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::cross_tenant::{DELETED_ACCOUNT_RECORDINGS, PURGE_EXPIRED};
use crate::entity::{block, call, callback, message, read, report, thread};
use crate::service::{AuthorKind, CLOSED, ConversationsService, now};
use crate::voice::recordings::RecordingEraser;

pub(crate) const PURGE: &str = "conversations.purge";

/// Số cuộc trò chuyện xoá mỗi lượt (giữ transaction ngắn).
const PURGE_BATCH: u64 = 200;

#[autoxide_kernel::async_trait]
impl PersonalData for ConversationsService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for ConversationsService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        forget(&RecordingEraser::Service(self), &event.tenant, user_id).await
    }
}

/// Phần dữ liệu cá nhân của `conversations` khi module đang tắt (chế độ nghỉ, bước 70 P9): cùng hàm
/// với lúc bật, không cần service. Bản ghi âm xoá bằng kho dùng chung và bộ nối thoại đang bật; thiếu kho thì
/// báo lỗi để event được thử lại (không báo xong khi bản ghi còn nằm lại), thiếu bộ nối thì giữ dấu vết ở nhà cung
/// cấp cho job dọn theo hạn.
pub(crate) struct DormantPrivacy {
    /// Cửa sang kho dùng chung (của `files` đang bật, hay `files` "nghỉ" tự mở) — đọc lúc xử lý.
    pub tenants: autoxide_kernel::unstable::tenancy::TenantDirectory,
    /// Bộ nối thoại của module đang bật, để xoá bản ghi ở nhà cung cấp.
    pub voice: Vec<Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>>,
}

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        let storage = self.tenants.shared_file_store(&DELETED_ACCOUNT_RECORDINGS)?;
        let eraser = RecordingEraser::Dormant { storage, voice: &self.voice };
        forget(&eraser, &event.tenant, user_id).await
    }
}

/// Khách sắp bị xoá vĩnh viễn: xoá bản ghi âm còn ở nhà cung cấp thoại (`voice/recordings.rs`), cả khi module bật lẫn
/// tắt. Chỉ giữ bộ nối thoại, KHÔNG giữ service hay sổ database: hook nằm trong sổ database của kernel (qua `moves`),
/// giữ lại sổ thì thành vòng `Arc` — sổ không bao giờ được giải phóng khi bỏ app (test `runtime_close`).
pub(crate) struct ProviderCopies {
    pub voice: Vec<Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>>,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::tenancy::BeforeTenantErased for ProviderCopies {
    async fn before_erase(&self, tenant: &TenantContext) -> Result<(), Error> {
        crate::voice::recordings::erase_provider_copies(&self.voice, tenant).await.map(|_| ())
    }
}

/// Các cuộc trò chuyện của người `user_id` và tin người đó viết.
async fn export(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let reader = tenant.db().read();
    let threads = reader
        .find::<thread::Model>()
        .filter(thread::Model::CUSTOMER_USER_ID.eq(Some(user_id)))
        .order_asc(thread::Model::ID)
        .all()
        .await?;
    let mut out = Vec::new();
    for thread in threads {
        let messages = reader
            .find::<message::Model>()
            .filter(message::Model::THREAD_ID.eq(thread.id))
            .filter(message::Model::AUTHOR_USER_ID.eq(Some(user_id)))
            .order_asc(message::Model::ID)
            .all()
            .await?;
        out.push(json!({
            "id": thread.id,
            "org_id": thread.org_id,
            "subject": thread.subject,
            "status": thread.status,
            "created_at": thread.created_at,
            "messages": messages.iter().map(|message| json!({
                "body": message.body,
                "media_ids": crate::service::media_of(message),
                "recalled": message.recalled_at.is_some(),
                "created_at": message.created_at,
            })).collect::<Vec<_>>(),
        }));
    }
    Ok(Value::Array(out))
}

/// Ẩn danh hoá người mua `user_id` (xem đầu file); `eraser` xoá bản ghi âm.
/// Như [`forget`], cho test của phần "nghỉ" (truyền kho thẳng vào).
#[cfg(test)]
pub(crate) async fn forget_for_test(
    eraser: &RecordingEraser<'_>,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    forget(eraser, tenant, user_id).await
}

async fn forget(
    eraser: &RecordingEraser<'_>,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    // Bản vừa commit: tài khoản bị xoá ngay sau khi mở cuộc trò chuyện thì cuộc đó (và cuộc gọi của nó) vẫn phải được
    // ẩn danh hoá — bản sao trễ sẽ bỏ sót.
    let threads: Vec<Uuid> = tenant
        .db()
        .read_latest()
        .find::<thread::Model>()
        .filter(thread::Model::CUSTOMER_USER_ID.eq(Some(user_id)))
        .select((thread::Model::ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    // Bản ghi âm và số trong yêu cầu gọi lại (gọi nơi lưu / nhà cung cấp: ngoài transaction).
    crate::voice::recordings::forget_calls(eraser, tenant, user_id, &threads).await?;
    let transaction = tenant.db().begin_write().await?;
    let ids: Vec<Uuid> = transaction
        .find::<thread::Model>()
        .filter(thread::Model::CUSTOMER_USER_ID.eq(Some(user_id)))
        .select((thread::Model::ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    if !ids.is_empty() {
        transaction
            .update::<message::Model>()
            .set(message::Model::BODY, String::new())
            .set(message::Model::MEDIA_IDS, "[]".to_owned())
            .set(message::Model::AUTHOR_USER_ID, None)
            .filter(message::Model::THREAD_ID.is_in(ids.clone()))
            .filter(message::Model::AUTHOR_KIND.eq(AuthorKind::Customer.as_str().to_owned()))
            .exec()
            .await?;
        let at = now();
        transaction
            .update::<thread::Model>()
            .set(thread::Model::CUSTOMER_USER_ID, None)
            .set(thread::Model::OPEN_KEY, None)
            .set(thread::Model::STATUS, CLOSED.to_owned())
            .set(thread::Model::CLOSED_AT, Some(at))
            .set(thread::Model::DRAFT_REPLY, None)
            .set(thread::Model::UPDATED_AT, at)
            .filter(thread::Model::ID.is_in(ids.clone()))
            .exec()
            .await?;
    }
    transaction.delete::<block::Model>().filter(block::Model::USER_ID.eq(user_id)).exec().await?;
    transaction.delete::<read::Model>().filter(read::Model::USER_ID.eq(user_id)).exec().await?;
    transaction
        .update::<report::Model>()
        .set(report::Model::REPORTER_USER_ID, None)
        .filter(report::Model::REPORTER_USER_ID.eq(Some(user_id)))
        .exec()
        .await?;
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, threads = ids.len(), "conversations of a deleted user anonymized");
    Ok(())
}

impl ConversationsService {
    /// Xoá cuộc trò chuyện có tin cuối trước hạn lưu (tính từ `now`) trên database của `all` (mọi khách của nó), theo
    /// lô; trả số cuộc đã xoá. Hạn lưu là của cả bản cài, nên quét cả database.
    pub(crate) async fn purge(&self, all: &AllTenants<'_>, now: Timestamp) -> Result<u64, Error> {
        purge(self.config.retention_days, all, now).await
    }
}

/// Việc của [`ConversationsService::purge`], không cần service: dùng chung với job dọn theo hạn khi module tắt
/// (chế độ nghỉ) — việc này không ghi event nào.
async fn purge(retention_days: u32, all: &AllTenants<'_>, now: Timestamp) -> Result<u64, Error> {
    let before = now - Duration::from_hours(24 * (i64::from(retention_days)));
    let mut total = 0;
    loop {
        // tenant-scope: job hạn lưu, tìm cuộc trò chuyện quá hạn của mọi khách. `read_latest()`: bản sao đọc trễ còn
        // trả cuộc vừa xoá ở lượt trước — lượt sau không xoá được gì mà vòng lặp vẫn chạy.
        let expired: Vec<(TenantKey, Uuid)> = all
            .read_latest()
            .find::<thread::Model>()
            .filter(thread::Model::LAST_MESSAGE_AT.lt(before))
            .select((thread::Model::TENANT_ID, thread::Model::ID))
            .limit(PURGE_BATCH)
            .all()
            .await?;
        if expired.is_empty() {
            break;
        }
        let ids: Vec<Uuid> = expired.iter().map(|(_, id)| *id).collect();
        let transaction = all.begin_write().await?;
        // Xoá cuộc trò chuyện trước, nhắc lại điều kiện hạn lưu: tin mới tới giữa lúc quét thì cuộc
        // đó còn lại — và chỉ xoá dòng con của cuộc đã thật sự bị xoá.
        // tenant-scope: job hạn lưu, xoá cuộc trò chuyện quá hạn của mọi khách.
        let removed = transaction
            .delete::<thread::Model>()
            .filter(thread::Model::ID.is_in(ids.clone()))
            .filter(thread::Model::LAST_MESSAGE_AT.lt(before))
            .exec()
            .await?;
        // Cuộc còn lại (tin mới tới giữa lúc quét): dòng con của chúng giữ nguyên.
        let survivors =
            || transaction.sub(thread::Model::ID).filter(thread::Model::ID.is_in(ids.clone()));
        // tenant-scope: dòng con của cuộc vừa xoá (job hạn lưu, mọi khách).
        transaction
            .delete::<message::Model>()
            .filter(message::Model::THREAD_ID.is_in(ids.clone()))
            .filter(!message::Model::THREAD_ID.in_sub(survivors()))
            .exec()
            .await?;
        // tenant-scope: dòng con của cuộc vừa xoá (job hạn lưu, mọi khách).
        transaction
            .delete::<read::Model>()
            .filter(read::Model::THREAD_ID.is_in(ids.clone()))
            .filter(!read::Model::THREAD_ID.in_sub(survivors()))
            .exec()
            .await?;
        // tenant-scope: dòng con của cuộc vừa xoá (job hạn lưu, mọi khách).
        transaction
            .delete::<report::Model>()
            .filter(report::Model::THREAD_ID.is_in(ids.clone()))
            .filter(!report::Model::THREAD_ID.in_sub(survivors()))
            .exec()
            .await?;
        // Yêu cầu gọi lại (số điện thoại đã mã hoá) đi cùng cuộc trò chuyện của nó.
        // tenant-scope: dòng con của cuộc vừa xoá (job hạn lưu, mọi khách).
        transaction
            .delete::<callback::Model>()
            .filter(callback::Model::THREAD_ID.is_in(ids.clone()))
            .filter(!callback::Model::THREAD_ID.in_sub(survivors()))
            .exec()
            .await?;
        // Cuộc gọi còn bản ghi (trong kho hay ở nhà cung cấp): không xoá ở đây (transaction không gọi mạng) — hạn
        // lưu về bây giờ, job dọn bản ghi xoá bản ghi rồi xoá dòng (cuộc trò chuyện đã đi). Cuộc gọi không còn bản
        // ghi: xoá cùng cuộc trò chuyện.
        let holds_recording = || {
            Cond::any()
                .with(call::Model::RECORDING_REF.is_not_null())
                .with(call::Model::PROVIDER_RECORDING_ID.is_not_null())
        };
        // tenant-scope: dòng con của cuộc vừa xoá (job hạn lưu, mọi khách).
        transaction
            .update::<call::Model>()
            .set(call::Model::RECORDING_EXPIRES_AT, Some(now))
            .filter(call::Model::THREAD_ID.is_in(ids.clone()))
            .filter(!call::Model::THREAD_ID.in_sub(survivors()))
            .filter(holds_recording())
            .exec()
            .await?;
        // tenant-scope: dòng con của cuộc vừa xoá (job hạn lưu, mọi khách).
        transaction
            .delete::<call::Model>()
            .filter(call::Model::THREAD_ID.is_in(ids.clone()))
            .filter(!call::Model::THREAD_ID.in_sub(survivors()))
            .filter(!holds_recording())
            .exec()
            .await?;
        transaction.commit().await?;
        total += removed;
        if (expired.len() as u64) < PURGE_BATCH {
            break;
        }
    }
    if total > 0 {
        tracing::info!(threads = total, "expired conversations deleted");
    }
    Ok(total)
}

pub(crate) struct Purge(pub Arc<ConversationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Purge {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&PURGE_EXPIRED)?;
        self.0.purge(&all, now()).await.map(|_| ())
    }
}

/// Job `conversations.purge` khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng
/// việc với lúc bật, theo hạn lưu của cấu hình bản cài.
pub(crate) struct DormantPurge {
    pub retention_days: u32,
}

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPurge {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&PURGE_EXPIRED)?;
        purge(self.retention_days, &all, now()).await.map(|_| ())
    }
}
