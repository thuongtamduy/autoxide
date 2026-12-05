//! Bảng `webhooks_endpoint` và `webhooks_delivery` (lớp `db` của kernel).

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
    /// Secret ký, đã mã hoá (`sealed:v1:…`); chỉ mở lúc ký.
    pub secret: String,
    /// JSON: danh sách tên event.
    pub events: String,
    pub disabled_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Nút tổ chức của endpoint. `None` (hay nút gốc): endpoint của cả khách, nhận event của mọi nhánh như cấu hình
    /// của khách. Nút nhánh: chỉ nhận event mà `org_id` nằm trong nhánh đó, kiểm lại quyền của `owner_id` mỗi event.
    pub org_id: Option<Uuid>,
    /// Người chịu trách nhiệm cho endpoint nhánh (người tạo, hay người sửa / bật lại sau cùng); `None`: cả khách.
    pub owner_id: Option<Uuid>,
    /// API key / grant OAuth người đó đã dùng (`None`: phiên đăng nhập); hết hiệu lực thì endpoint tạm dừng.
    pub owner_credential: Option<Uuid>,
    /// Bản chụp quyền (JSON `PrincipalSnapshot`) lúc đó: endpoint không bao giờ nhận hơn những gì họ thấy lúc ấy.
    pub owner_limit: Option<String>,
    /// Vì sao máy chủ tự tắt endpoint (`owner_unavailable`, `permission_lost`, `credential_revoked`,
    /// `review_after_upgrade`); `None`: người tắt.
    pub paused_reason: Option<String>,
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
