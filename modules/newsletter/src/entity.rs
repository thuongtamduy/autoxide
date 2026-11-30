//! Bảng của module `newsletter` (lớp `db` của kernel, D-20261126-kernel-data-layer). Chỉ dùng trong module này.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Bảng `newsletter_campaigns`: một lần gửi bản tin tới một danh sách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_campaigns", scope = tenant)]
pub(crate) struct CampaignRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub list_id: Uuid,
    pub subject: String,
    pub preheader: Option<String>,
    pub body_text: String,
    pub body_html: Option<String>,
    /// Ngôn ngữ của chân thư: `en` hoặc `vi`.
    pub locale: String,
    /// Thư quảng cáo: nhãn đầu tiêu đề, giới hạn mỗi 24 giờ, bắt buộc địa chỉ người gửi.
    pub advertising: bool,
    /// `draft`, `scheduled`, `sending`, `paused`, `sent` hoặc `cancelled`.
    pub status: String,
    pub scheduled_at: Option<Timestamp>,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    /// Đã chụp xong danh sách người nhận vào `newsletter_deliveries`.
    pub prepared_at: Option<Timestamp>,
    /// Lượt chạy: tăng mỗi lần gửi / hẹn giờ / tiếp tục. Job của lượt cũ thấy khác số thì thôi.
    pub run: i32,
    /// Nguồn tự động (vd `content.entry`) và khoá trong nguồn — unique: một bài một chiến dịch.
    pub source: Option<String>,
    pub source_ref: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// `static` (gửi đúng như viết) hay `template` (mẫu dựng riêng cho từng người nhận, D-367).
    pub format: String,
}

/// Bảng `newsletter_deliveries`: một dòng cho mỗi người nhận của một chiến dịch — gửi tiếp đúng
/// chỗ khi bị ngắt, không gửi trùng khi job chạy lại.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_deliveries", scope = tenant)]
pub(crate) struct DeliveryRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub campaign_id: Uuid,
    pub subscriber_id: Uuid,
    /// `pending`, `sent`, `failed` hoặc `skipped`.
    pub status: String,
    pub attempts: i32,
    /// SHA-256 của token huỷ đăng ký trong mail này (token chỉ có trong mail). Có giá trị
    /// nghĩa là một worker đã nhận gửi dòng này.
    pub unsubscribe_token_hash: Option<String>,
    pub claimed_at: Option<Timestamp>,
    pub sent_at: Option<Timestamp>,
    /// Lý do `skipped` / `failed` (`suppressed`, `unsubscribed`, `hard_bounce`…).
    pub error: Option<String>,
    /// Người nhận huỷ đăng ký bằng link của chính thư này (D-269).
    pub unsubscribed_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// Bảng `newsletter_lists`: danh sách bản tin.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_lists", scope = tenant)]
pub(crate) struct ListRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// Slug, unique: website gửi khi đăng ký.
    pub key: String,
    /// JSON `{en, vi}`.
    pub name: String,
    /// JSON `{en, vi}`.
    pub description: String,
    /// Đăng ký công khai phải xác nhận qua mail.
    pub double_opt_in: bool,
    /// Người lạ thấy và đăng ký được.
    pub public: bool,
    /// Chiến dịch cho bài mới: `off`, `draft` hoặc `send`.
    pub new_posts: String,
    /// Chỉ bài mới bằng ngôn ngữ này (`en`/`vi`); `None`: mọi ngôn ngữ.
    pub new_post_locale: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Bảng `newsletter_subscribers`: một dòng cho mỗi địa chỉ email, dùng chung cho mọi danh sách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_subscribers", scope = tenant)]
pub(crate) struct SubscriberRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// Email đã chuẩn hoá (trim + chữ thường), unique.
    pub email: String,
    pub name: Option<String>,
    /// Ngôn ngữ của mail xác nhận và chân thư: `en` hoặc `vi`.
    pub locale: String,
    /// `active` hoặc `blocked`.
    pub status: String,
    pub blocked_reason: Option<String>,
    /// JSON object do quản trị viên đặt.
    pub attributes: String,
    /// Số lần soft bounce từ lần bị chặn gần nhất.
    pub soft_bounces: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Bảng `newsletter_subscriptions`: người đăng ký nào ở danh sách nào, trạng thái riêng của từng
/// danh sách. Khoá chính (`tenant_id`, `subscriber_id`, `list_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_subscriptions", scope = tenant)]
pub(crate) struct SubscriptionRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: TenantKey,
    pub subscriber_id: Uuid,
    pub list_id: Uuid,
    /// `unconfirmed`, `confirmed` hoặc `unsubscribed`.
    pub status: String,
    /// JSON bằng chứng đồng ý `{text, version, at, source, ip_fingerprint}`, nếu có.
    pub consent: Option<String>,
    /// Lý do bộ chống spam giữ lại (`too_fast,duplicate`…): đăng ký bị buộc xác nhận qua mail.
    pub hold_reason: Option<String>,
    pub requested_at: Timestamp,
    pub confirmed_at: Option<Timestamp>,
    pub unsubscribed_at: Option<Timestamp>,
    pub updated_at: Timestamp,
    /// Sổ đồng ý của `compliance` đã biết tới đâu: `''`, `granted` hay `withdrawn` (D-367).
    pub ledger_state: String,
}

/// Bảng `newsletter_suppressions`: địa chỉ không bao giờ nhận mail chiến dịch.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_suppressions", scope = tenant)]
pub(crate) struct SuppressionRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// Email đã chuẩn hoá, unique.
    pub email: String,
    /// `hard_bounce`, `soft_bounce`, `complaint` hoặc `manual`.
    pub reason: String,
    /// Ghi chú của quản trị viên hay mã lỗi SMTP.
    pub note: Option<String>,
    pub created_at: Timestamp,
}
