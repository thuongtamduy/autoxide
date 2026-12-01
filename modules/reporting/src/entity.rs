//! Bảng của module `reporting` (lớp `db` của kernel, D-20261126-kernel-data-layer) — mọi bảng là cấp khách hàng
//! (`tenant_id`).
//!
//! - `reporting_local_facts`: số liệu rút từ event, ở database của khách NGUỒN (`tenant_id` là
//!   khách nguồn); `forwarded_at` null = chưa đẩy lên kho của cây.
//! - `reporting_facts`, `reporting_fact_dimensions`, `reporting_daily`: kho của cây, ở database
//!   của khách GỐC (`tenant_id` là khách gốc, `source_tenant_id` là khách nguồn).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Bảng `reporting_local_facts`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "reporting_local_facts", scope = tenant)]
pub(crate) struct LocalFactRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub source_event_id: Uuid,
    /// Thứ tự của số liệu trong event (một event có thể sinh nhiều số liệu).
    pub fact_index: i32,
    pub kind: String,
    /// Nút sở hữu; số liệu không nêu nút thì là nút gốc (= ID của khách).
    pub org_id: Uuid,
    pub occurred_at: Timestamp,
    /// Ngày theo múi giờ của nút nguồn lúc rút.
    pub local_day: Date,
    pub amount_minor: Option<i64>,
    pub amount_currency: Option<String>,
    pub quantity: Option<i64>,
    /// JSON `{tên chiều: giá trị}`.
    pub dimensions: String,
    pub created_at: Timestamp,
    pub forwarded_at: Option<Timestamp>,
}

/// Bảng `reporting_facts`: số liệu ở kho của cây.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "reporting_facts", scope = tenant)]
pub(crate) struct FactRow {
    /// Bằng ID của số liệu cục bộ.
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách gốc của cây (chủ kho).
    pub tenant_id: TenantKey,
    pub source_tenant_id: Uuid,
    pub kind: String,
    pub org_id: Uuid,
    pub occurred_at: Timestamp,
    pub local_day: Date,
    pub amount_minor: Option<i64>,
    pub amount_currency: Option<String>,
    pub quantity: Option<i64>,
    pub dimensions: String,
    pub received_at: Timestamp,
}

/// Bảng `reporting_fact_dimensions` (khoá chính `(tenant_id, fact_id, name)`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "reporting_fact_dimensions", scope = tenant)]
pub(crate) struct DimensionRow {
    pub tenant_id: TenantKey,
    pub fact_id: Uuid,
    pub name: String,
    pub value: String,
}

/// Bảng `reporting_daily`: tổng theo ngày (khoá chính `(tenant_id, source_tenant_id, org_id, kind, local_day,
/// currency)`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "reporting_daily", scope = tenant)]
pub(crate) struct DailyRow {
    pub tenant_id: TenantKey,
    pub source_tenant_id: Uuid,
    pub org_id: Uuid,
    pub kind: String,
    pub local_day: Date,
    /// Chuỗi rỗng khi số liệu không có tiền: khoá chạy như nhau trên hai database.
    pub currency: String,
    pub amount_minor: i64,
    pub quantity: i64,
    pub fact_count: i64,
}

/// Bảng `reporting_rehomes`: nhật ký dời kho báo cáo (bước 38), một dòng mỗi lượt tách / gộp, ở database của
/// khách nhận.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "reporting_rehomes", scope = tenant)]
pub(crate) struct RehomeRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách nhận của lượt tách / gộp.
    pub tenant_id: TenantKey,
    pub relocation_id: Uuid,
    pub from_root: Uuid,
    pub to_root: Uuid,
    /// `running` / `done`.
    pub status: String,
    pub moved_facts: i64,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}
