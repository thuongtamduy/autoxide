//! Bảng `webhooks_endpoint` và `webhooks_delivery` (lớp `db` của kernel, D-20261126-kernel-data-layer).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một địa chỉ nhận webhook của khách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "webhooks_endpoint", scope = tenant)]
pub(crate) struct EndpointRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu endpoint (bước 33): handle `tenant.db()` tự lọc theo cột này.
    pub tenant_id: TenantKey,
    pub url: String,
    pub description: String,
    /// Secret ký, đã mã hoá (`sealed:v1:…`, D-278); chỉ mở lúc ký.
    pub secret: String,
    /// JSON: danh sách tên event.
    pub events: String,
    pub disabled_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một lần gửi một event tới một endpoint.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "webhooks_delivery", scope = tenant)]
pub(crate) struct DeliveryRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách của endpoint (bước 33).
    pub tenant_id: TenantKey,
    pub endpoint_id: Uuid,
    pub event_id: Uuid,
    pub event_name: String,
    pub body: String,
    pub status: String,
    pub attempts: i32,
    pub response_status: Option<i32>,
    pub last_error: Option<String>,
    pub created_at: Timestamp,
    pub last_attempt_at: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
}
