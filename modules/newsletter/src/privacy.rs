//! Dữ liệu cá nhân trong module `newsletter`.
//!
//! - Theo email (người đăng ký không có tài khoản): `GET` / `DELETE
//!   /api/v1/newsletter/data?email=` (`audience/subscribers.rs`), permission `newsletter.export`.
//!   Người đăng ký KHÔNG gắn với tài khoản: đăng ký công khai chỉ có email, nên mọi yêu cầu của
//!   chủ dữ liệu đi theo email.
//! - Theo tài khoản: chỉ `created_by` của danh sách và chiến dịch. Xuất: những thứ người đó tạo.
//!   Tài khoản bị xoá (`privacy::USER_DELETED`): bỏ trống `created_by`; danh sách và chiến dịch
//!   vẫn giữ (là của site). Nhận lại cùng event thì kết quả không đổi. Module đang bật xếp thêm một lượt xoá
//!   lần hai sau 30 phút ([`FORGET_AGAIN`]): thư nháp mà việc đang chạy lúc đó (bộ nháp chiến dịch AI của `content`,
//!   qua tool `create_campaign`) tạo muộn, mang ID người đã xoá, cũng được bỏ trống.

use autoxide_kernel::db::Queries;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{CampaignRow, ListRow};
use crate::service::NewsletterService;

#[autoxide_kernel::async_trait]
impl PersonalData for NewsletterService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for NewsletterService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        forget(event, Some(&self.jobs)).await
    }
}

/// Phần dữ liệu cá nhân của `newsletter` khi module đang tắt (chế độ nghỉ, bước 70 P9): cùng hàm với
/// lúc bật; chỉ cần database của khách, không cần service.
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

/// Dữ liệu của người `user_id` cho bản xuất dữ liệu cá nhân.
async fn export(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let read = tenant.db().read();
    let lists = read.find::<ListRow>().filter(ListRow::CREATED_BY.eq(Some(user_id))).all().await?;
    let campaigns =
        read.find::<CampaignRow>().filter(CampaignRow::CREATED_BY.eq(Some(user_id))).all().await?;
    Ok(json!({
        "lists": lists.iter().map(|row| json!({
            "id": row.id,
            "key": row.key,
            "created_at": row.created_at,
        })).collect::<Vec<_>>(),
        "campaigns": campaigns.iter().map(|row| json!({
            "id": row.id,
            "subject": row.subject,
            "status": row.status,
            "created_at": row.created_at,
        })).collect::<Vec<_>>(),
    }))
}

/// Lượt xoá lần hai, [`AGAIN_AFTER`] sau việc xoá tài khoản: chạy lại cùng phần gỡ (chạy lại không đổi kết quả).
/// Payload của job giữ ID người đã xoá tới khi hàng job dọn job đã xong (7 ngày sau): cần cho chính việc xoá. Module bị
/// tắt trước khi job tới hạn thì job chờ tới khi module bật lại (kernel chỉ chạy job theo lịch của module tắt).
/// Ràng buộc: việc ghi thay người dùng tới module này (tool gọi từ job AI của module khác) phải xong trước mốc này.
pub(crate) const FORGET_AGAIN: &str = "newsletter.forget_again";
const AGAIN_AFTER: autoxide_kernel::time::Duration = autoxide_kernel::time::Duration::from_mins(30);

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ForgetAgain {
    pub user_id: Uuid,
}

impl Job for ForgetAgain {
    const KIND: &'static str = FORGET_AGAIN;
}

/// Bộ chạy lượt xoá lần hai (job của khách).
pub(crate) struct ForgetAgainRunner;

#[autoxide_kernel::async_trait]
impl JobHandler for ForgetAgainRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a newsletter forget job must belong to a tenant"))?;
        let input: ForgetAgain = serde_json::from_value(job.payload.clone())
            .map_err(|error| Error::internal(format!("newsletter forget job payload: {error}")))?;
        forget_user(tenant, input.user_id, None).await
    }
}

/// Tài khoản bị xoá (xem đầu file). `again`: hàng job của module đang bật — xếp lượt xoá lần hai.
async fn forget(event: &Delivered, again: Option<&JobQueue>) -> Result<(), Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(());
    };
    // Tài khoản bị xoá ở khách của event: chỉ bỏ `created_by` ở dữ liệu của khách đó.
    forget_user(&event.tenant, user_id, again).await
}

/// Phần gỡ của [`forget`] cho người `user_id` của khách `tenant`.
async fn forget_user(
    tenant: &TenantContext,
    user_id: Uuid,
    again: Option<&JobQueue>,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let lists = transaction
        .update::<ListRow>()
        .set(ListRow::CREATED_BY, None)
        .filter(ListRow::CREATED_BY.eq(Some(user_id)))
        .exec()
        .await?;
    let campaigns = transaction
        .update::<CampaignRow>()
        .set(CampaignRow::CREATED_BY, None)
        .filter(CampaignRow::CREATED_BY.eq(Some(user_id)))
        .exec()
        .await?;
    if let Some(jobs) = again {
        // Một lần cho mỗi người (event giao lại không xếp thêm).
        let options = EnqueueOptions::default()
            .run_at(autoxide_kernel::time::Timestamp::now() + AGAIN_AFTER)
            .unique_key(format!("{FORGET_AGAIN}:{user_id}"));
        jobs.enqueue(&transaction, tenant, &ForgetAgain { user_id }, options).await?;
    }
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, lists, campaigns, "newsletter items of a deleted user unlinked");
    Ok(())
}
