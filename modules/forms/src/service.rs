//! Service của `forms`: MỌI logic nằm ở đây và các file theo tính năng — `forms.rs` + `forms/`
//! (định nghĩa form, trường), `submissions/` (gửi công khai, hộp thư, CSV, mail báo),
//! `retention.rs`, `privacy.rs`. Handler REST và tool MCP chỉ lấy dữ liệu vào rồi gọi service —
//! cùng kết quả, cùng permission (luật kiến trúc 8). Mỗi lệnh ghi đi cùng event trong CÙNG
//! transaction (luật kiến trúc 3); gọi mạng (chống spam, gửi mail) nằm NGOÀI transaction.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::i18n::Translations;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{TenantContext, TenantSettings, parsed_setting};
use autoxide_kernel::unstable::antispam::SpamGuard;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::public_url::PublicUrl;
use autoxide_kernel::unstable::storage::{Storage, TenantStorage};

use crate::config::FormsConfig;

// Service không giữ database: mỗi hàm nhận `tenant` và dùng database của khách đó (bước 33).
pub(crate) struct FormsService {
    pub(crate) outbox: Outbox,
    pub(crate) guard: Arc<SpamGuard>,
    pub(crate) secret: SecretKey,
    pub(crate) mailer: Arc<dyn Mailer>,
    pub(crate) translations: Translations,
    /// Nơi lưu file xuất CSV (module `files` công bố).
    pub(crate) storage: Arc<dyn Storage>,
    pub(crate) jobs: JobQueue,
    /// Địa chỉ công khai của API, để link tải bản xuất là link tuyệt đối khi đã cấu hình.
    pub(crate) public_url: Arc<PublicUrl>,
    pub(crate) config: FormsConfig,
    /// Cấu hình theo khách của kernel (`forms.retention_days`).
    pub(crate) settings: Arc<dyn TenantSettings>,
    /// Audit đọc dữ liệu nhạy cảm (bước 54 P8): câu trả lời của biểu mẫu.
    pub(crate) sensitive: Arc<autoxide_kernel::privacy::SensitiveReads>,
}

/// Thứ service cần từ kernel và module khác.
pub(crate) struct Parts {
    pub outbox: Outbox,
    pub guard: Arc<SpamGuard>,
    pub secret: SecretKey,
    pub mailer: Arc<dyn Mailer>,
    pub translations: Translations,
    pub storage: Arc<dyn Storage>,
    pub jobs: JobQueue,
    pub public_url: Arc<PublicUrl>,
    pub settings: Arc<dyn TenantSettings>,
    pub sensitive: Arc<autoxide_kernel::privacy::SensitiveReads>,
}

impl FormsService {
    pub(crate) fn new(parts: Parts, config: FormsConfig) -> Self {
        FormsService {
            outbox: parts.outbox,
            guard: parts.guard,
            secret: parts.secret,
            mailer: parts.mailer,
            translations: parts.translations,
            storage: parts.storage,
            jobs: parts.jobs,
            public_url: parts.public_url,
            config,
            settings: parts.settings,
            sensitive: parts.sensitive,
        }
    }

    /// Nơi lưu file xuất của khách `tenant` (khoá có tiền tố khách).
    pub(crate) fn store(&self, tenant: &TenantContext) -> TenantStorage {
        TenantStorage::new(self.storage.clone(), tenant)
    }
}

/// Thời hạn giữ bài mặc định của khách: cấu hình theo khách `forms.retention_days` (khi có `settings`), thiếu thì
/// `AUTOXIDE_FORMS_RETENTION_DAYS`.
pub(crate) async fn retention_days(
    settings: Option<&dyn TenantSettings>,
    config: &crate::config::FormsConfig,
    tenant: &TenantContext,
) -> Result<u32, Error> {
    let Some(settings) = settings else {
        return Ok(config.retention_days);
    };
    let setting = &crate::config::TENANT_RETENTION_DAYS;
    let days =
        parsed_setting(settings, tenant, setting, crate::config::tenant_retention_days).await?;
    Ok(days.unwrap_or(config.retention_days))
}

/// Bây giờ, cắt tới micro giây để hai database trả cùng giá trị.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

pub(crate) use autoxide_kernel::db::is_unique_violation;

/// Đọc cột JSON đã do chính module ghi; hỏng là lỗi nội bộ.
pub(crate) fn from_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, Error> {
    serde_json::from_str(text).map_err(Error::internal)
}

pub(crate) fn to_json<T: serde::Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(Error::internal)
}

/// Số nguyên dương của cấu hình hay đầu vào sang cột `INTEGER` (i32 trên Postgres).
pub(crate) fn to_i32(value: u32) -> Result<i32, Error> {
    i32::try_from(value).map_err(Error::internal)
}

pub(crate) fn form_not_found() -> Error {
    Error::not_found("forms.not_found", "No form has this id or key.")
}

pub(crate) fn submission_not_found(id: uuid::Uuid) -> Error {
    Error::not_found("forms.submission_not_found", "No submission has the id `{id}`.")
        .with_param("id", id)
}
