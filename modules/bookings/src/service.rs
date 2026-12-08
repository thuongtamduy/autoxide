//! Service của module `bookings`: MỌI logic nằm ở đây và ở các file con (`setup`, `openings`,
//! `booking`…). Handler REST và tool MCP chỉ lấy dữ liệu vào, gọi service, trả envelope.
//!
//! Dữ liệu theo khách (bước 33) và theo nút (bước 34): mọi truy vấn đi qua `tenant.db()` (lớp `db` tự lọc khách); lệnh ghi
//! kiểm `require_write_at` TRONG transaction ghi; bản ghi ngoài phạm vi đọc báo như không có (404).

use autoxide_kernel::access::OrgTarget;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::settings::Settings;

/// Phụ thuộc lấy lúc `start`: bắt buộc thì có, tuỳ chọn thì `None` khi không có module cung cấp.
pub(crate) struct BookingsService {
    pub outbox: Outbox,
    pub settings: Settings,
    pub jobs: autoxide_kernel::job::JobQueue,
    /// Cửa sang khách khác của `bookings`: chỉ cho các lịch quét mọi khách mở khách của từng lịch tìm được
    /// (lý do ở `cross_tenant`).
    pub tenants: autoxide_kernel::unstable::tenancy::TenantDirectory,
    pub ledger: Option<std::sync::Arc<dyn autoxide_ledger::api::Ledger>>,
    pub notifier: Option<std::sync::Arc<dyn autoxide_notifications::api::Notifier>>,
    pub sms: Option<std::sync::Arc<dyn autoxide_kernel::unstable::sms::SmsSender>>,
    /// Ngân sách mã SMS chung của kernel: mọi chỗ gửi mã một lần cùng tiêu.
    pub sms_codes: autoxide_kernel::unstable::throttle::SmsCodeBudget,
    /// Cấu hình theo khách (mẫu câu SMS mang mã).
    pub tenant_settings: std::sync::Arc<dyn autoxide_kernel::tenancy::TenantSettings>,
    pub secret: Option<autoxide_kernel::secret::SecretKey>,
}

/// Bây giờ, cắt tới micro giây: Postgres lưu tới micro giây, SQLite lưu nguyên. Cắt trước để hai
/// database trả về cùng một giá trị.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Đích kiểm quyền của bản ghi ở nút `org` (bản ghi của module không có cột chủ).
pub(crate) fn at(org: Uuid) -> OrgTarget {
    OrgTarget::unowned(OrgId::from_uuid(org))
}

/// Lỗi "ngoài phạm vi" của lệnh đọc thành `not_found` (không lộ bản ghi tồn tại).
pub(crate) fn hidden(
    result: Result<(), Error>,
    not_found: impl FnOnce() -> Error,
) -> Result<(), Error> {
    result.map_err(|error| if error.code() == "org_out_of_scope" { not_found() } else { error })
}

/// Kiểm "giá trị phải nằm trong [min, max] và là bội số của `step`", gom vào `problems`.
pub(crate) fn check_minutes(
    problems: &mut Vec<FieldError>,
    field: &str,
    value: i32,
    min: i32,
    max: i32,
    step: i32,
) {
    if value < min || value > max || value % step != 0 {
        problems.push(
            FieldError::new(field, "range", "must be {min} to {max} minutes, in steps of {step}")
                .with_param("min", min)
                .with_param("max", max)
                .with_param("step", step),
        );
    }
}

/// Chữ ngắn: bỏ khoảng trắng hai đầu, `min`..=`max` ký tự.
pub(crate) fn check_text(
    problems: &mut Vec<FieldError>,
    field: &str,
    value: &str,
    min: usize,
    max: usize,
) {
    let length = value.trim().chars().count();
    if length < min || length > max {
        problems.push(
            FieldError::new(field, "length", "must be {min} to {max} characters")
                .with_param("min", min)
                .with_param("max", max),
        );
    }
}

/// Báo mọi vấn đề của đầu vào một lần.
pub(crate) fn finish(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}
