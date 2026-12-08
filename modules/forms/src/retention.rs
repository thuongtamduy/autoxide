//! Job dọn dẹp hằng ngày `forms.cleanup`: xoá bài spam quá `AUTOXIDE_FORMS_SPAM_RETENTION_DAYS`,
//! xoá bài quá thời hạn giữ của form (`retention_days`, mặc định theo cấu hình
//! `forms.retention_days` của khách, thiếu thì `AUTOXIDE_FORMS_RETENTION_DAYS`; 0 là giữ mãi), xoá dấu vết IP quá
//! `AUTOXIDE_FORMS_IP_RETENTION_DAYS`, xoá bài "mồ côi" (form của nó không còn — lưới an toàn,
//! vì không có foreign key), xoá bản xuất CSV quá `AUTOXIDE_FORMS_EXPORT_KEEP_HOURS` (file
//! trước, dòng sau), và dọn nonce, bộ đếm đã hết hạn. Chạy lại bao nhiêu lần cũng ra
//! cùng kết quả.
//!
//! Job theo lịch chạy một lần cho mỗi database (bước 33): việc gắn với form (thời hạn giữ, bản
//! xuất, event) chạy theo từng khách có dữ liệu trên database đó; xoá dấu vết IP, bài mồ côi,
//! nonce và bộ đếm quét cả database.

use autoxide_kernel::time::Timestamp;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId, TenantSettings};
use autoxide_kernel::unstable::antispam::SpamGuard;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::throttle::Throttle;
use uuid::Uuid;

use crate::config::FormsConfig;
use crate::entity::{export, form, submission};
use crate::events;
use crate::service::{FormsService, now};
use crate::submissions::inbox::SubmissionStatus;

pub(crate) const CLEANUP: &str = "forms.cleanup";

/// Đã dọn những gì.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Cleaned {
    pub spam: u64,
    pub expired: u64,
    pub fingerprints: u64,
    /// Bài của form đã bị xoá.
    pub orphans: u64,
    /// Bản xuất CSV quá hạn giữ (file và dòng).
    pub exports: u64,
}

pub(crate) struct Cleanup {
    pub service: Arc<FormsService>,
    /// Cửa sang khách khác: mở khách của từng dòng quét được (lý do `forms.cleanup`).
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?;
        self.service.cleanup(&self.tenants, all, now()).await.map(|_| ())
    }
}

/// Job dọn theo hạn khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng việc với
/// lúc bật, không có service — không ghi event (không ai giao event của module tắt), kho file chung đọc lúc chạy qua
/// cửa sang khách khác (kho của `files` đang bật hay `files` "nghỉ"), cấu hình theo khách và bộ chống spam của kernel nếu có.
pub(crate) struct DormantCleanup {
    pub config: FormsConfig,
    /// Cửa sang khách khác của module tắt: khách của từng dòng quét được, kho file chung.
    pub tenants: TenantDirectory,
    pub guard: Option<Arc<SpamGuard>>,
    pub settings: Option<Arc<dyn TenantSettings>>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for DormantCleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = Sweep {
            config: &self.config,
            settings: self.settings.as_deref(),
            guard: self.guard.as_deref(),
            outbox: None,
            storage: self.tenants.shared_file_store(&crate::cross_tenant::CLEANUP)?,
        };
        let all = job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?;
        sweep.cleanup(&self.tenants, all, now()).await.map(|_| ())
    }
}

/// Thứ việc dọn theo hạn cần: của service khi module bật, của phần "nghỉ" khi tắt.
pub(crate) struct Sweep<'a> {
    pub config: &'a FormsConfig,
    /// Cấu hình theo khách (`forms.retention_days`); thiếu thì dùng mặc định của bản cài.
    pub settings: Option<&'a dyn TenantSettings>,
    /// Dọn nonce của bộ chống spam; thiếu thì bỏ qua (nonce không chứa dữ liệu cá nhân).
    pub guard: Option<&'a SpamGuard>,
    /// Ghi event `forms.submissions_expired`; module tắt thì không.
    pub outbox: Option<&'a Outbox>,
    /// Nơi lưu file xuất CSV. Thiếu mà còn file quá hạn thì báo lỗi (job thử lại), không xoá dòng khi file còn.
    pub storage: Option<Arc<dyn Storage>>,
}

impl FormsService {
    /// Bộ dọn theo hạn của module đang bật.
    pub(crate) fn sweep(&self) -> Sweep<'_> {
        Sweep {
            config: &self.config,
            settings: Some(self.settings.as_ref()),
            guard: Some(&self.guard),
            outbox: Some(&self.outbox),
            storage: Some(self.storage.clone()),
        }
    }

    /// Dọn database của `all` theo thời hạn, coi `now` là bây giờ (test truyền thời điểm tương lai). `all`: handle
    /// mọi khách của database của job (`JobContext::sweep_all_tenants`); `tenants` mở khách của từng dòng quét được.
    pub(crate) async fn cleanup(
        &self,
        tenants: &TenantDirectory,
        all: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Cleaned, Error> {
        self.sweep().cleanup(tenants, all, now).await
    }
}

impl Sweep<'_> {
    /// Dọn database của `all` theo thời hạn, coi `now` là bây giờ (test truyền thời điểm tương lai). `all`: handle
    /// mọi khách của database của job (`JobContext::sweep_all_tenants`); `tenants` mở khách của từng dòng quét được.
    pub(crate) async fn cleanup(
        &self,
        tenants: &TenantDirectory,
        all: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Cleaned, Error> {
        let mut cleaned = Cleaned::default();
        // Khách có form hay bản xuất trên database này (quét cả database, qua index có
        // `tenant_id` đứng đầu).
        let read = all.read();
        let mut found: BTreeSet<Uuid> = read
            .find::<form::Model>()
            .select((form::Model::TENANT_ID,))
            .group_by(form::Model::TENANT_ID)
            .all()
            .await?
            .into_iter()
            .map(|(id,): (TenantKey,)| id.as_uuid())
            .collect();
        found.extend(
            read.find::<export::Model>()
                .select((export::Model::TENANT_ID,))
                .group_by(export::Model::TENANT_ID)
                .all()
                .await?
                .into_iter()
                .map(|(id,): (TenantKey,)| id.as_uuid()),
        );
        // Một khách lỗi (vd thiếu kho file khi module tắt) không chặn các khách sau và phần quét cả database; báo lỗi
        // đầu tiên ở cuối để job được thử lại.
        let mut failed = None;
        for id in found {
            match tenants
                .open_other_tenant(TenantId::from_uuid(id), &crate::cross_tenant::CLEANUP)
                .await
            {
                Ok(tenant) => {
                    if let Err(error) = self.cleanup_tenant(&tenant, now, &mut cleaned).await {
                        tracing::warn!(tenant_id = %id, code = error.code(), "forms cleanup failed for a tenant");
                        failed.get_or_insert(error);
                    }
                }
                // Khách đã bị xoá khỏi sổ: dữ liệu còn lại do việc xoá khách lo, không đoán ở đây.
                Err(error) => {
                    tracing::warn!(tenant_id = %id, error = %error, "forms cleanup skipped a tenant");
                }
            }
        }
        let ip_before = now
            - autoxide_kernel::time::Duration::from_hours(
                24 * (i64::from(self.config.ip_retention_days)),
            );
        // Job hạn lưu IP, chạy cho mọi khách trên database (handle `all_tenants`); mỗi việc một transaction ngắn.
        let write = all.begin_write().await?;
        cleaned.fingerprints = write
            .update::<submission::Model>()
            .set(submission::Model::IP_FINGERPRINT, None)
            .filter(submission::Model::IP_FINGERPRINT.is_not_null())
            .filter(submission::Model::CREATED_AT.lt(ip_before))
            .exec()
            .await?;
        write.commit().await?;
        // Bài mà form không còn (không có foreign key; nhận bài đã khoá dòng form nên không
        // còn đường tạo bài mồ côi, đây là lưới an toàn cho dữ liệu cũ): xoá, dữ liệu cá nhân
        // không ai đọc được thì không giữ.
        // Job xoá bài mồ côi của mọi khách trên database.
        let write = all.begin_write().await?;
        cleaned.orphans = write
            .delete::<submission::Model>()
            .filter(!submission::Model::FORM_ID.in_sub(write.sub(form::Model::ID)))
            .exec()
            .await?;
        if let Some(guard) = self.guard {
            guard.purge_nonces(&write, "forms").await?;
        }
        write.commit().await?;
        // Bộ đếm quá một ngày (kernel tự dọn sau 25 giờ; ở đây sớm hơn một giờ), transaction riêng của lượt quét.
        let write = all.begin_write().await?;
        Throttle::new("forms", 1, Duration::from_secs(3600))?
            .purge(&write, now - autoxide_kernel::time::Duration::from_hours(24))
            .await?;
        write.commit().await?;
        if cleaned != Cleaned::default() {
            tracing::info!(
                spam = cleaned.spam,
                expired = cleaned.expired,
                fingerprints = cleaned.fingerprints,
                orphans = cleaned.orphans,
                exports = cleaned.exports,
                "forms cleanup"
            );
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(cleaned),
        }
    }

    /// Phần dọn của khách `tenant`: bài quá hạn giữ của từng form, bản xuất quá hạn.
    pub(crate) async fn cleanup_tenant(
        &self,
        tenant: &TenantContext,
        now: Timestamp,
        cleaned: &mut Cleaned,
    ) -> Result<(), Error> {
        let spam_before = now
            - autoxide_kernel::time::Duration::from_hours(
                24 * (i64::from(self.config.spam_retention_days)),
            );
        // Bản vừa commit: thời hạn giữ của form quyết bài nào bị xoá (bản sao trễ có thể còn thời hạn cũ, ngắn hơn).
        let forms = tenant.db().read_latest().find::<form::Model>().all().await?;
        let default_days = self.retention_days(tenant).await?;
        for form in &forms {
            cleaned.spam += self
                .expire(tenant, form, spam_before, Some(SubmissionStatus::Spam), "spam")
                .await?;
            let days = form
                .retention_days
                .and_then(|days| u32::try_from(days).ok())
                .unwrap_or(default_days);
            if days > 0 {
                let before =
                    now - autoxide_kernel::time::Duration::from_hours(24 * (i64::from(days)));
                cleaned.expired += self.expire(tenant, form, before, None, "retention").await?;
            }
        }
        let expired = crate::submissions::exports::expired_exports(tenant, now).await?;
        if !expired.is_empty() {
            // Kho riêng của placement trước (`TenantStorage::new` cũng chọn nó), không thì kho chung: module tắt mà
            // bản cài không có kho chung vẫn xoá được file ở kho riêng của placement.
            let storage = tenant.own_storage().cloned().or_else(|| self.storage.clone()).ok_or_else(|| {
                Error::internal(
                    "module `forms` is turned off and no file storage is available (module `files` and \
                     AUTOXIDE_FILES_*): expired CSV exports cannot be deleted yet",
                )
            })?;
            cleaned.exports +=
                crate::submissions::exports::purge_exports(&storage, tenant, expired).await?;
        }
        Ok(())
    }

    /// Xoá bài của `form` gửi trước `before` (chỉ trạng thái `status`, nếu có), kèm một event.
    async fn expire(
        &self,
        tenant: &TenantContext,
        form: &form::Model,
        before: Timestamp,
        status: Option<SubmissionStatus>,
        reason: &str,
    ) -> Result<u64, Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut condition = Cond::all()
            .with(submission::Model::FORM_ID.eq(form.id))
            .with(submission::Model::CREATED_AT.lt(before));
        if let Some(status) = status {
            condition = condition.with(submission::Model::STATUS.eq(status.as_str().to_owned()));
        }
        let count = transaction.delete::<submission::Model>().filter(condition).exec().await?;
        if count > 0
            && let Some(outbox) = self.outbox
        {
            let change = events::SubmissionsExpired {
                before: events::ExpiredSubmissions {
                    org_id: form.org_id,
                    form_id: form.id,
                    form_key: form.key.clone(),
                    count,
                    reason: reason.to_owned(),
                },
            };
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    events::form_subject(form.id),
                    &change,
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(count)
    }

    /// Thời hạn giữ bài mặc định của khách (`forms.retention_days`, thiếu thì `AUTOXIDE_FORMS_RETENTION_DAYS`).
    async fn retention_days(&self, tenant: &TenantContext) -> Result<u32, Error> {
        crate::service::retention_days(self.settings, self.config, tenant).await
    }
}
