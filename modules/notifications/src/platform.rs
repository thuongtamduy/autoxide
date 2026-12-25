//! Thông báo của nền tảng tới quản trị viên mọi khách: nhân sự nền tảng gửi một lần;
//! job duyệt danh sách khách theo lô 50, mỗi khách gửi tới mọi quản trị viên (in-app + email). Khoá
//! chống trùng theo ID thông báo: job chạy lại không gửi trùng ai.
//!
//! Khách lỗi tạm (database của khách không trả lời, đang bảo trì hay chuyển database) không chặn khách khác và không bị bỏ:
//! mỗi khách như vậy thành một job riêng ([`TenantNoticeJob`]) ghi cùng transaction với lượt kế, thử lại theo job queue tới
//! [`TENANT_ATTEMPTS`] lần rồi vào dead-letter cho người vận hành thấy. Khách không gửi được hẳn (đã xoá, tạm khoá) thì bỏ
//! qua; khách đang dựng cũng vậy, vì chưa có ai ở đó khi thông báo được gửi.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{PageQuery, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::tenancy::{TenantFilter, ensure_serving};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::api::{Category, Notification, Recipient};
use crate::events;
use crate::permissions::PLATFORM_NOTICES_SEND;
use crate::registry::{PLATFORM_NOTICE, PLATFORM_SECURITY_NOTICE};
use crate::service::NotificationsService;

/// Số khách mỗi lượt job.
const BATCH: u32 = 50;

/// Số lần thử của job riêng một khách lỗi tạm: vài ngày (backoff của job queue tới một giờ mỗi lần, như thư của `mail`), vì
/// database hỏng hay chuyển khách có thể lâu hơn nhiều một lỗi mạng.
const TENANT_ATTEMPTS: i32 = 120;

/// Trạng thái khách nhận được thông báo, ngay hay sau khi phục vụ lại.
const REACHABLE: [&str; 3] = ["active", "maintenance", "moving"];

/// Một thông báo của nền tảng cần gửi.
#[derive(Debug, Clone)]
pub(crate) struct NewPlatformNotice {
    /// `security` hay `transactional`.
    pub category: String,
    pub title: String,
    pub body: String,
    pub link: Option<String>,
}

/// Job gửi thông báo của nền tảng tới một lô khách; còn khách thì xếp lượt kế.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PlatformNoticeJob {
    pub notice_id: Uuid,
    pub category: String,
    pub title: String,
    pub body: String,
    pub link: Option<String>,
    /// `next_cursor` của trang khách trước; `None`: trang đầu.
    pub cursor: Option<String>,
}

impl Job for PlatformNoticeJob {
    const KIND: &'static str = "notifications.platform_notice";
}

/// Job gửi thông báo của nền tảng tới MỘT khách mà lượt chung không gửi được vì lỗi tạm.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TenantNoticeJob {
    pub tenant_id: Uuid,
    pub notice: PlatformNoticeJob,
}

impl Job for TenantNoticeJob {
    const KIND: &'static str = "notifications.platform_notice_tenant";
}

/// Lỗi mà thử lại cũng vậy: khách đã xoá hay tạm khoá, nội dung bị từ chối.
fn refused_for_good(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::Forbidden | ErrorKind::Validation | ErrorKind::BadRequest
    )
}

impl NotificationsService {
    /// Xếp hàng thông báo tới quản trị viên mọi khách: nhân sự nền tảng có
    /// `notifications.platform_notices.send`. Trả ID thông báo.
    pub(crate) async fn queue_platform_notice(
        &self,
        principal: &Principal,
        input: NewPlatformNotice,
    ) -> Result<Uuid, Error> {
        principal.require(&PLATFORM_NOTICES_SEND)?;
        autoxide_kernel::unstable::tenancy::require_platform(principal)?;
        let mut problems = Vec::new();
        if !["security", "transactional"].contains(&input.category.as_str()) {
            problems.push(FieldError::new(
                "category",
                "invalid",
                "must be `security` or `transactional`",
            ));
        }
        if input.title.trim().is_empty() || input.title.chars().count() > 200 {
            problems.push(FieldError::new("title", "length", "must be 1 to 200 characters"));
        }
        if input.body.trim().is_empty() || input.body.chars().count() > 5000 {
            problems.push(FieldError::new("body", "length", "must be 1 to 5000 characters"));
        }
        if let Some(link) = &input.link
            && !self.links.valid(link)
        {
            problems.push(FieldError::new("link", "invalid", "must be a path starting with `/`, or an https URL on this site's host or a host in AUTOXIDE_NOTIFICATIONS_LINK_HOSTS, at most 2000 characters"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let notice_id = Uuid::now_v7();
        let platform = self.directory.platform_tenant(&crate::cross_tenant::PLATFORM_NOTICE)?;
        let job = PlatformNoticeJob {
            notice_id,
            category: input.category.clone(),
            title: input.title,
            body: input.body,
            link: input.link,
            cursor: None,
        };
        let transaction = platform.db().begin_write().await?;
        self.jobs
            .enqueue(
                &transaction,
                &platform,
                &job,
                EnqueueOptions::default().unique_key(format!("platform_notice:{notice_id}")),
            )
            .await?;
        let event = events::PlatformNoticeQueued { notice_id, category: input.category.clone() };
        self.outbox
            .record(
                &transaction,
                &platform,
                Actor::from(principal),
                Some(format!("notifications.platform_notice:{notice_id}")),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(notice_id = %notice_id, "platform notice queued");
        Ok(notice_id)
    }

    /// Gửi thông báo tới quản trị viên của một khách.
    async fn notice_to(
        &self,
        tenant: &TenantContext,
        job: &PlatformNoticeJob,
    ) -> Result<(), Error> {
        let kind = if job.category == Category::Security.as_str() {
            PLATFORM_SECURITY_NOTICE
        } else {
            PLATFORM_NOTICE
        };
        let mut notification = Notification::new(
            kind.key(),
            Recipient::TenantAdmins,
            json!({"title": job.title, "body": job.body}),
            format!("platform_notice:{}", job.notice_id),
        );
        notification.link = job.link.clone();
        self.notify(tenant, notification).await.map(|_| ())
    }

    /// Một lượt của job: một trang khách (bỏ khách không ở [`REACHABLE`]); còn trang sau thì xếp lượt kế.
    pub(crate) async fn fan_out(&self, job: &PlatformNoticeJob) -> Result<(), Error> {
        let Some(tenants) = &self.tenants else {
            // Bản cài không có sổ khách (test tối giản): chỉ khách mặc định.
            let platform = self.directory.platform_tenant(&crate::cross_tenant::PLATFORM_NOTICE)?;
            return self.notice_to(&platform, job).await;
        };
        let request = PageRequest::try_from(PageQuery::new(
            Some(BATCH.to_string()),
            job.cursor.clone(),
            Some("asc".to_owned()),
        ))?;
        // Không lọc `active` trong câu: khách đang bảo trì hay chuyển database phải có job riêng, không thì mất tin.
        let page = tenants.list(&TenantFilter::new(), &request).await?;
        let mut later = Vec::new();
        for tenant in page.data.iter().filter(|row| REACHABLE.contains(&row.status.as_str())) {
            // Một khách lỗi (database tạm không trả lời) không chặn các khách khác: gửi lại riêng cho khách đó.
            if let Err(error) = self.notice_to_tenant(tenant.id, job).await {
                tracing::warn!(tenant_id = %tenant.id, error = %error, "platform notice failed for a tenant; it is tried again on its own");
                later.push(tenant.id);
            }
        }
        if later.is_empty() && page.pagination.next_cursor.is_none() {
            return Ok(());
        }
        let platform = self.directory.platform_tenant(&crate::cross_tenant::PLATFORM_NOTICE)?;
        // Job của các khách lỗi và lượt kế cùng một transaction: ghi hỏng thì cả lượt chạy lại, không khách nào bị quên
        // (khách đã nhận thì khoá chống trùng chặn). Lượt chạy lại không xếp thêm: khoá theo thông báo và khách.
        let transaction = platform.db().begin_write().await?;
        for tenant_id in later {
            let retry = TenantNoticeJob {
                tenant_id,
                notice: PlatformNoticeJob { cursor: None, ..job.clone() },
            };
            self.jobs
                .enqueue(
                    &transaction,
                    &platform,
                    &retry,
                    EnqueueOptions::default()
                        .unique_key(format!("platform_notice:{}:tenant:{tenant_id}", job.notice_id))
                        .max_attempts(TENANT_ATTEMPTS),
                )
                .await?;
        }
        if let Some(next) = page.pagination.next_cursor {
            let following = PlatformNoticeJob { cursor: Some(next.clone()), ..job.clone() };
            self.jobs
                .enqueue(
                    &transaction,
                    &platform,
                    &following,
                    EnqueueOptions::default()
                        .unique_key(format!("platform_notice:{}:{next}", job.notice_id)),
                )
                .await?;
        }
        transaction.commit().await
    }

    /// Gửi thông báo tới quản trị viên của khách `id`. Khách không gửi được hẳn (đã xoá, tạm khoá) thì bỏ qua; `Err`: lỗi
    /// tạm, gọi lại được (mỗi quản trị viên một khoá chống trùng).
    async fn notice_to_tenant(&self, id: Uuid, job: &PlatformNoticeJob) -> Result<(), Error> {
        let reason = &crate::cross_tenant::PLATFORM_NOTICE;
        let sent = match self.directory.open_other_tenant(TenantId::from_uuid(id), reason).await {
            // Khách đang bảo trì / chuyển database: chưa ghi gì vào đó, lỗi tạm `tenant_maintenance`.
            Ok(tenant) => match ensure_serving(&tenant) {
                Ok(()) => self.notice_to(&tenant, job).await,
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        match sent {
            Err(error) if refused_for_good(&error) => {
                tracing::warn!(tenant_id = %id, code = error.code(), "platform notice skipped a tenant");
                Ok(())
            }
            other => other,
        }
    }
}

/// Bộ chạy job `notifications.platform_notice_tenant`.
pub(crate) struct TenantNoticeRunner(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for TenantNoticeRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Ok(retry) = serde_json::from_value::<TenantNoticeJob>(job.payload.clone()) else {
            return Ok(());
        };
        self.0.notice_to_tenant(retry.tenant_id, &retry.notice).await
    }
}

/// Bộ chạy job `notifications.platform_notice`.
pub(crate) struct PlatformNoticeRunner(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for PlatformNoticeRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Ok(notice) = serde_json::from_value::<PlatformNoticeJob>(job.payload.clone()) else {
            return Ok(());
        };
        self.0.fan_out(&notice).await
    }
}
