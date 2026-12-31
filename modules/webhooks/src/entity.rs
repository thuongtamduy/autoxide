//! Bảng `webhooks_endpoint`, `webhooks_delivery`, `webhooks_attempt` và `webhooks_send_slot` (lớp `db` của kernel).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một địa chỉ nhận webhook của khách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "webhooks_endpoint", scope = tenant)]
pub(crate) struct EndpointRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu endpoint: handle `tenant.db()` tự lọc theo cột này.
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
    /// Vì sao máy chủ tự tắt endpoint (`owner_unavailable`, `permission_lost`, `credential_revoked` — credential bị thu
    /// hồi hay không còn dùng được: key dạng cũ `axk_`; `delivery_failing`; `insecure_url` — địa chỉ `http://` mà máy chủ không còn cho phép; `endpoint_gone` — bên nhận trả 410; `creator_outside_tenant` — người ngoài khách dựng, ở khách từng là khách con);
    /// `None`: người tắt.
    pub paused_reason: Option<String>,
    /// Secret cũ (đã mã hoá) còn ký kèm sau một lần xoay có thời gian chồng; `None`: không có.
    pub previous_secret: Option<String>,
    /// Tới lúc này secret cũ thôi ký.
    pub previous_secret_expires_at: Option<Timestamp>,
    /// Lần gửi hỏng hẳn đầu tiên kể từ lần thành công gần nhất; `None`: đang ổn.
    pub failing_since: Option<Timestamp>,
    /// JSON: tên các header tuỳ biến, theo thứ tự tên.
    pub header_names: String,
    /// Header tuỳ biến `{tên: giá trị}` dạng JSON, đã mã hoá (`sealed:v1:…`); `None`: không có.
    pub headers: Option<String>,
    /// Số lần thử liên tiếp gần nhất bị lỗi (mọi lần gửi tới endpoint); một lần thành công đưa về 0 (`load`).
    pub failures: i32,
    /// Endpoint đang hỏng liên tiếp: tới lúc này các lần gửi khác chờ (không gửi, không tính lần thử); `None`: không chờ.
    pub retry_after: Option<Timestamp>,
}

/// Một lần gửi một event tới một endpoint.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "webhooks_delivery", scope = tenant)]
pub(crate) struct DeliveryRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách của endpoint.
    pub tenant_id: TenantKey,
    pub endpoint_id: Uuid,
    pub event_id: Uuid,
    pub event_name: String,
    pub body: String,
    pub status: String,
    pub attempts: i32,
    pub response_status: Option<i32>,
    pub last_error: Option<String>,
    /// Phần đầu thân phản hồi của lần thử cuối (đã cắt ngắn).
    pub response_body: Option<String>,
    pub created_at: Timestamp,
    pub last_attempt_at: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
    /// Mốc bắt đầu cửa sổ thử (tạo, gửi lại, mở lại; `load`); `None` (dòng trước khi có cột): `created_at`.
    pub retry_from: Option<Timestamp>,
    /// Từ lúc này lần gửi không cần thân nữa (xong, hỏng hẳn hay bị bỏ qua): thân (`body`) và phần đầu
    /// phản hồi bị xoá sau `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` ngày, rồi cột về `NULL`. `NULL`: đang chờ gửi, hay thân
    /// đã bị xoá (khi đó `body` rỗng).
    pub body_kept_since: Option<Timestamp>,
    /// Nút tổ chức của event (`Delivered::org_id`) lúc ghi; `None`: event không nêu nút, hay dòng ghi trước khi có cột.
    /// Bộ gửi cần nó để xét lại chủ hiện tại của endpoint nhánh (`scope::Owners::decide`).
    pub event_org_id: Option<Uuid>,
    /// `updated_at` của endpoint mà chủ và danh sách event đã quyết định lần gửi này (lúc ghi). Endpoint đổi từ đó
    /// (người khác nhận làm chủ, đổi event, bật lại) thì bộ gửi xét lại trước khi gửi. `None`: dòng ghi trước khi có
    /// cột — so với `created_at`.
    pub endpoint_version: Option<Timestamp>,
}

/// Phần của một lần gửi mà danh sách endpoint hiện (`last_delivery`), cùng bảng với [`DeliveryRow`]. Record riêng để
/// câu "lần gửi mới nhất" không đọc thân request, phản hồi và các cột khác: chúng dài (thân là cả payload của event) và
/// SQLite chép từng ô của từng dòng ra khỏi thư viện, mỗi lần chép đi qua một lock chung của cả tiến trình.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "webhooks_delivery", scope = tenant)]
pub(crate) struct LatestDeliveryRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub endpoint_id: Uuid,
    pub event_name: String,
    pub status: String,
    pub response_status: Option<i32>,
    pub created_at: Timestamp,
    pub last_attempt_at: Option<Timestamp>,
}

/// Một lần thử gửi một lần gửi.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "webhooks_attempt", scope = tenant)]
pub(crate) struct AttemptRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub delivery_id: Uuid,
    /// Thứ tự của lần thử trong lần gửi (1, 2, …).
    pub attempt: i32,
    pub attempted_at: Timestamp,
    pub response_status: Option<i32>,
    /// Mili giây từ lúc gửi tới lúc đọc xong câu trả lời; `None`: không gửi.
    pub duration_ms: Option<i32>,
    /// Lỗi rút gọn (một trong vài câu cố định), không kèm URL hay chi tiết.
    pub error: Option<String>,
}

/// Một chỗ gửi đang được giữ: một lần gửi đang chạy tới endpoint `endpoint_id` (xem `load`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "webhooks_send_slot", scope = tenant)]
pub(crate) struct SlotRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub endpoint_id: Uuid,
    /// Số của chỗ, từ 0 tới giới hạn đồng thời của endpoint.
    pub slot: i32,
    /// Mã của lần giữ: chỉ người giữ trả được chỗ.
    pub holder: Uuid,
    /// Quá lúc này mà chưa trả (tiến trình chết giữa chừng) thì chỗ được lấy lại.
    pub held_until: Timestamp,
}
