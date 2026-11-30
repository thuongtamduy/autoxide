//! Bảng của module `notifications` (lớp `db` của kernel, D-20261126-kernel-data-layer), đều cấp khách hàng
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
    /// `security`, `transactional` hay `marketing`.
    pub category: String,
    pub channel: String,
    pub user_id: Option<Uuid>,
    /// Email / số E.164 (xoá sau hạn lưu); push và in-app: `None` (gửi theo `user_id`).
    pub address: Option<String>,
    /// Mục đích đồng ý (tin quảng cáo), rỗng với tin khác.
    pub purpose: String,
    pub locale: String,
    /// JSON (xoá thành `{}` sau hạn lưu).
    pub params: String,
    pub link: Option<String>,
    /// `queued`, `deferred`, `sent`, `failed`, `skipped` hay `canceled`.
    pub status: String,
    pub skip_reason: String,
    pub not_before: Option<Timestamp>,
    pub attempts: i32,
    pub provider_reference: Option<String>,
    pub error_code: Option<String>,
    /// SHA-256 của phần thô token huỷ nhận (email quảng cáo).
    pub unsubscribe_token_hash: Option<String>,
    pub dedupe_key: String,
    pub created_at: Timestamp,
    pub sent_at: Option<Timestamp>,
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
    pub title: String,
    pub body: String,
    pub link: Option<String>,
    pub read_at: Option<Timestamp>,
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

/// Câu chữ thay mẫu mặc định của khách; khoá chính (`tenant_id`, `kind`, `channel`, `locale`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_templates", scope = tenant)]
pub(crate) struct Template {
    pub tenant_id: TenantKey,
    pub kind: String,
    pub channel: String,
    pub locale: String,
    /// UUIDv7 cấp khi ghi lần đầu (dòng cũ: cấp ở migration `m0011`), cho cursor của danh sách; unique trong
    /// khách (`notifications_templates_id_key`). `Option` vì trên SQLite cột để nullable (m0011); ứng dụng luôn ghi.
    pub id: Option<Uuid>,
    pub title: String,
    pub body: String,
    pub short: String,
    /// Mã mẫu ZNS đã được Zalo duyệt (kênh `zns`).
    pub zns_template_id: Option<String>,
    pub updated_by: Option<Uuid>,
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
    /// Secret xác thực, mã hoá bằng `Sealer` của kernel (D-257).
    pub auth_secret: String,
    pub user_agent: Option<String>,
    pub failures: i32,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// Token thiết bị di động (D-220).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_device_tokens", scope = tenant)]
pub(crate) struct DeviceToken {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// `ios` hay `android`.
    pub platform: String,
    /// Token, mã hoá bằng `Sealer` của kernel (D-257).
    pub token: String,
    /// SHA-256 của token.
    pub token_key: String,
    pub app_id: String,
    pub locale: Option<String>,
    pub failures: i32,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// Tin mời đăng ký nhận quảng cáo đã gửi: mỗi (kênh, địa chỉ) một lần. Khoá chính (`tenant_id`, `channel`,
/// `subject_key`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notifications_invitations", scope = tenant)]
pub(crate) struct Invitation {
    pub tenant_id: TenantKey,
    pub channel: String,
    /// SHA-256 của địa chỉ (hay ID người dùng).
    pub subject_key: String,
    pub sent_at: Timestamp,
}

/// Bản nháp mẫu khách tự soạn (D-206): mỗi (loại, kênh, ngôn ngữ) một bản.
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
    pub zns_template_id: Option<String>,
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
    pub zns_template_id: Option<String>,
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
pub(crate) fn all() -> [autoxide_kernel::db::RecordInfo; 11] {
    use autoxide_kernel::db::RecordInfo;
    [
        RecordInfo::of::<Message>(),
        RecordInfo::of::<Inbox>(),
        RecordInfo::of::<Preference>(),
        RecordInfo::of::<Template>(),
        RecordInfo::of::<PushSubscription>(),
        RecordInfo::of::<DeviceToken>(),
        RecordInfo::of::<Invitation>(),
        RecordInfo::of::<TemplateDraft>(),
        RecordInfo::of::<TemplateVersion>(),
        RecordInfo::of::<TemplateLive>(),
        RecordInfo::of::<Branding>(),
    ]
}
