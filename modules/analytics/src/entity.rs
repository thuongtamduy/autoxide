//! Bảng của module `analytics` (lớp `db` của kernel, D-20261126-kernel-data-layer); mọi bảng là cấp khách hàng
//! (`tenant_id`). Chỉ dùng trong module này.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Bảng `analytics_events`: sự kiện thô, giữ ngắn (`AUTOXIDE_ANALYTICS_RAW_RETENTION_DAYS`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "analytics_events", scope = tenant)]
pub(crate) struct EventRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub site_org_id: Uuid,
    pub occurred_at: Timestamp,
    /// Ngày UTC `YYYY-MM-DD`.
    pub day: String,
    /// Loại sự kiện (cột `type`; `r#`: `type` là từ khoá của Rust, derive bỏ tiền tố khi đặt tên cột).
    pub r#type: String,
    /// Khoá phiên ẩn danh (22 ký tự base64url); phiên phía máy chủ bắt đầu bằng `~`.
    pub session_key: String,
    /// Chỉ khi người dùng đồng ý theo dõi theo người.
    pub user_id: Option<Uuid>,
    pub path: String,
    pub referrer_host: Option<String>,
    pub source: String,
    pub landing: bool,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_term: Option<String>,
    pub utm_content: Option<String>,
    pub object: Option<String>,
    /// JSON.
    pub props: Option<String>,
}

/// Bảng `analytics_daily`: số gộp theo ngày, một website, một chiều, một giá trị.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "analytics_daily", scope = tenant)]
pub(crate) struct DailyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub site_org_id: Uuid,
    pub day: String,
    /// `total`, `page`, `source`, `campaign`, `object`, `type`.
    pub dimension: String,
    pub value: String,
    pub views: i64,
    pub visitors: i64,
    pub events: i64,
    pub bounces: i64,
}

/// Bảng `analytics_funnel_daily`: số phiên của mỗi bước phễu theo ngày.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "analytics_funnel_daily", scope = tenant)]
pub(crate) struct FunnelDailyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub site_org_id: Uuid,
    pub day: String,
    pub funnel: String,
    pub step: i32,
    pub step_key: String,
    pub sessions: i64,
}

/// Bảng `analytics_day_keys`: khoá ngẫu nhiên của từng ngày cho khoá phiên (khoá chính `(tenant_id, day)`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "analytics_day_keys", scope = tenant)]
pub(crate) struct DayKeyRow {
    pub tenant_id: TenantKey,
    pub day: String,
    pub key: String,
    pub created_at: Timestamp,
}

/// Bảng `analytics_rollups`: ngày nào đã gộp xong (khoá chính `(tenant_id, day)`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "analytics_rollups", scope = tenant)]
pub(crate) struct RollupRow {
    pub tenant_id: TenantKey,
    pub day: String,
    pub rolled_at: Timestamp,
}
