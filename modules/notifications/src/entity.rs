//! Bảng của module `notifications` (lớp `db` của kernel), đều cấp khách hàng
//! (`tenant_id`). Chỉ dùng trong module này.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Nhật ký gửi: mỗi (thông báo, kênh) một dòng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_messages", scope = tenant)]
pub(crate) struct Message {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub kind: String,
    /// `security` hay `transactional`.
    pub category: String,
    /// Lý do nhận (`api::Reason`), chép sang hộp thư khi giao in-app.
    pub reason: String,
    pub channel: String,
    pub user_id: Option<Uuid>,
    /// Email / số E.164 (xoá sau hạn lưu); push và in-app: `None` (gửi theo `user_id`).
    pub address: Option<String>,
    pub locale: String,
    /// JSON (xoá thành `{}` sau hạn lưu).
    pub params: String,
    pub link: Option<String>,
    /// `queued`, `batched` (chờ gom vào mail tổng hợp), `sent`, `failed`, `skipped` hay `canceled` (tài khoản người
    /// nhận bị xoá trước khi gửi).
    pub status: String,
    pub skip_reason: String,
    pub attempts: i32,
    pub provider_reference: Option<String>,
    pub error_code: Option<String>,
    pub dedupe_key: String,
    /// Người nhận đã chuẩn hoá (`user:<id>`, `email:<HMAC của địa chỉ>`, `phone:<HMAC của số E.164>`, khoá theo khách
    /// — không giữ địa chỉ; quá hạn lưu job dọn thay khoá băm bằng `purged:<id>`): khoá chống trùng chỉ duy nhất trong
    /// một (loại, người nhận) — tin của người này không làm yêu cầu tới người khác bị coi là "đã gửi" (không dò được ai
    /// đã nhận khoá nào). Rỗng ở tin ghi trước cột này.
    pub recipient_key: String,
    pub created_at: Timestamp,
    pub sent_at: Option<Timestamp>,
    /// Giờ yên lặng của người nhận: tin chỉ gửi từ lúc này (job gửi hẹn tới lúc đó).
    pub deliver_after: Option<Timestamp>,
    /// Email gửi tay: cc, bcc, đính kèm, bản chụp quyền người gọi (JSON, `crate::mail_extras`). Có bcc: KHÔNG BAO GIỜ
    /// trả ra ngoài nguyên cột (xoá sau hạn lưu).
    pub mail_extras: Option<String>,
}

/// Giờ yên lặng và gom tin của một người; không có dòng là không yên lặng, không gom.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_delivery_settings", scope = tenant)]
pub(crate) struct DeliverySetting {
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// `HH:MM` giờ địa phương; cùng có hay cùng không với `quiet_end`.
    pub quiet_start: Option<String>,
    pub quiet_end: Option<String>,
    /// Múi giờ IANA; `None`: múi giờ của tài khoản, không có thì UTC.
    pub time_zone: Option<String>,
    /// `off`, `hourly` hay `daily`.
    pub digest: String,
    pub updated_at: Timestamp,
}

/// Hộp thư trong ứng dụng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_inbox", scope = tenant)]
pub(crate) struct Inbox {
    /// Bằng ID của tin in-app: gửi lại không tạo dòng thứ hai.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub kind: String,
    pub category: String,
    /// Lý do nhận (`api::Reason`).
    pub reason: String,
    pub title: String,
    pub body: String,
    pub link: Option<String>,
    pub read_at: Option<Timestamp>,
    /// Đã xử lý xong: rời hộp thư chính, bị dọn sau 90 ngày (trừ tin đã lưu). Cột boolean để index
    /// (`tenant_id`, `user_id`, `done`, `id`) khớp đúng bộ lọc mặc định.
    pub done: bool,
    /// Lúc đánh dấu xong; tính hạn dọn.
    pub done_at: Option<Timestamp>,
    /// Đã lưu: giữ lại, không bị dọn theo hạn.
    pub saved: bool,
    pub created_at: Timestamp,
}

/// Tuỳ chọn nhận của người dùng; không có dòng là bật. Khoá chính (`tenant_id`, `user_id`, `target`,
/// `channel`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_preferences", scope = tenant)]
pub(crate) struct Preference {
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// `kind:<khoá>` hay `category:<nhóm>`.
    pub target: String,
    pub channel: String,
    pub enabled: bool,
    pub updated_at: Timestamp,
}

/// Đăng ký web push của trình duyệt.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_push_subscriptions", scope = tenant)]
pub(crate) struct PushSubscription {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub endpoint: String,
    /// SHA-256 của `endpoint`.
    pub endpoint_key: String,
    pub p256dh: String,
    /// Secret xác thực, mã hoá bằng `Sealer` của kernel.
    pub auth_secret: String,
    pub user_agent: Option<String>,
    pub failures: i32,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// Token thiết bị di động.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_device_tokens", scope = tenant)]
pub(crate) struct DeviceToken {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// `ios` hay `android`.
    pub platform: String,
    /// Token, mã hoá bằng `Sealer` của kernel.
    pub token: String,
    /// SHA-256 của token.
    pub token_key: String,
    pub app_id: String,
    pub locale: Option<String>,
    pub failures: i32,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// Bản nháp mẫu khách tự soạn: mỗi (loại, kênh, ngôn ngữ) một bản.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_template_drafts", scope = tenant)]
pub(crate) struct TemplateDraft {
    pub tenant_id: TenantKey,
    pub kind: String,
    pub channel: String,
    pub locale: String,
    pub subject: String,
    pub body_text: String,
    pub body_html: Option<String>,
    pub short: String,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Bản đã xuất bản của mẫu khách tự soạn: ghi một lần, không sửa (giữ 20 bản gần nhất).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_template_versions", scope = tenant)]
pub(crate) struct TemplateVersion {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub kind: String,
    pub channel: String,
    pub locale: String,
    pub version: i32,
    pub subject: String,
    pub body_text: String,
    pub body_html: Option<String>,
    pub short: String,
    pub published_by: Option<Uuid>,
    pub published_at: Timestamp,
}

/// Bản đang dùng của mẫu khách tự soạn: số phiên bản trong `notifications_template_versions`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_template_live", scope = tenant)]
pub(crate) struct TemplateLive {
    pub tenant_id: TenantKey,
    pub kind: String,
    pub channel: String,
    pub locale: String,
    pub version: i32,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Thương hiệu của mail HTML của khách (logo, màu, chân thư); khoá chính `tenant_id`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_branding", scope = tenant)]
pub(crate) struct Branding {
    pub tenant_id: TenantKey,
    pub brand_name: Option<String>,
    pub logo_url: Option<String>,
    /// `#rrggbb`.
    pub primary_color: String,
    /// `#rrggbb`.
    pub background_color: String,
    pub footer_text: Option<String>,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Mọi record của module, cho `Manifest::records`.
/// Bảng event của module (`notifications_events`, bảng phụ kernel dựng trong migration của module): chỉ các cột cần để
/// xoá event hộp thư của người dùng đã bị xoá. Không insert qua nó (outbox ghi event).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_events", scope = tenant)]
pub(crate) struct OwnEvent {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub name: String,
    /// The `recipient` of an event declared `to_recipient`, copied by the outbox (indexed with `tenant_id`).
    pub recipient_user_id: Option<Uuid>,
    pub payload: String,
}

pub(crate) fn all() -> [autoxide_kernel::db::RecordInfo; 11] {
    use autoxide_kernel::db::RecordInfo;
    [
        RecordInfo::of::<Message>(),
        RecordInfo::of::<Inbox>(),
        RecordInfo::of::<Preference>(),
        RecordInfo::of::<PushSubscription>(),
        RecordInfo::of::<DeviceToken>(),
        RecordInfo::of::<TemplateDraft>(),
        RecordInfo::of::<TemplateVersion>(),
        RecordInfo::of::<TemplateLive>(),
        RecordInfo::of::<Branding>(),
        RecordInfo::of::<DeliverySetting>(),
        RecordInfo::of::<OwnEvent>(),
    ]
}
