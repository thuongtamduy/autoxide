//! Record của bảng `audit_entry`, `audit_chain` và `audit_forgotten` (lớp `db` của kernel).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một dòng audit log.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_entry", scope = tenant)]
pub(crate) struct AuditEntry {
    // Khoá chính của bảng là (`tenant_id`, `id`): `id` (ID của event) chỉ duy nhất trong một khách — dòng ghi lại khi
    // tách / gộp giữ cùng `id` ở khách khác. Mọi câu theo `id` đi qua handle của khách hay lọc `tenant_id`.
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách của event: mỗi khách một chuỗi băm.
    pub tenant_id: TenantKey,
    pub module: String,
    pub action: String,
    pub actor_user_id: Option<Uuid>,
    pub actor_api_key_id: Option<Uuid>,
    pub actor_kind: Option<String>,
    pub subject: Option<String>,
    /// Nút tổ chức của bản ghi event nói tới (`org_id` của payload; không có: nút gốc của khách). "Hoạt động gần đây"
    /// và `audit.read` lọc theo cột này bằng quy tắc phạm vi của permission đọc.
    pub org_id: Uuid,
    pub before: Option<String>,
    pub after: Option<String>,
    pub details: Option<String>,
    pub occurred_at: Timestamp,
    pub recorded_at: Timestamp,
    /// Vị trí trong chuỗi băm (1, 2, 3…): bộ ghi điền khi nối dòng vào chuỗi.
    pub sequence: Option<i64>,
    pub payload_hash: Option<String>,
    pub chain_hash: Option<String>,
    /// Khoá chuỗi đã ký dòng (`audit-v2`); trống ở dòng `v1`.
    pub chain_key_id: Option<Uuid>,
    /// Nguồn request đã ghi event (NĐ 333/2026 Điều 16 khoản 6 điểm b: IP, cổng nguồn của đăng nhập / đăng xuất):
    /// request id, IP và cổng nguồn của client; trống với event của job / lệnh. Không bị xoá khi bỏ dữ liệu của tài
    /// khoản hay khách đã xoá (là nhật ký hệ thống), chỉ mất cùng dòng khi hết thời hạn lưu.
    pub request_id: Option<String>,
    pub client_ip: Option<String>,
    pub client_port: Option<i32>,
    /// HMAC của nguồn request dưới khoá chuỗi đã ký dòng (`chain_key_id`): nguồn nằm ngoài chuỗi băm (bước bỏ dữ liệu
    /// không được đụng tới nó) mà vẫn không sửa được; có khi có một trong ba cột trên.
    pub origin_mac: Option<String>,
}

/// Nguồn request của một dòng, cho bước kiểm chuỗi (`crate::chain::verify`): chỉ các cột cần để kiểm `origin_mac`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_entry", scope = tenant)]
pub(crate) struct OriginEntry {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub sequence: Option<i64>,
    pub chain_key_id: Option<Uuid>,
    pub request_id: Option<String>,
    pub client_ip: Option<String>,
    pub client_port: Option<i32>,
    pub origin_mac: Option<String>,
}

/// Các cột của `audit_entry` mà chuỗi băm dùng (mọi cột trừ `org_id`), cố định theo schema của `m0001_create_audit`.
/// Kiểm chuỗi và data upgrade `u0001_sign_chain_heads` đọc qua Record này: upgrade chạy (cả `down`) ở đúng schema đó,
/// nên Record đầy đủ ([`AuditEntry`]) có cột thêm về sau sẽ hỏng. Không thêm cột vào đây; chỉ đọc và cập nhật cột
/// chuỗi, không insert qua nó (dòng mới thiếu `org_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_entry", scope = tenant)]
pub(crate) struct ChainedEntry {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub module: String,
    pub action: String,
    pub actor_user_id: Option<Uuid>,
    pub actor_api_key_id: Option<Uuid>,
    pub actor_kind: Option<String>,
    pub subject: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub details: Option<String>,
    pub occurred_at: Timestamp,
    pub recorded_at: Timestamp,
    pub sequence: Option<i64>,
    pub payload_hash: Option<String>,
    pub chain_hash: Option<String>,
    pub chain_key_id: Option<Uuid>,
}

/// Bảng `audit_chain`: mỗi khách một dòng (`name` = [`HEAD`](crate::chain::HEAD)) giữ số thứ tự và mã băm của dòng
/// cuối trong chuỗi của khách. Khoá chính là (`tenant_id`, `name`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_chain", scope = tenant)]
pub(crate) struct ChainHead {
    pub tenant_id: TenantKey,
    pub name: String,
    pub sequence: i64,
    pub hash: String,
    /// Số thứ tự đầu tiên của đoạn `audit-v2` (dòng trước đó băm `v1`); có ở mọi đầu chuỗi sau
    /// `u0001_sign_chain_heads`.
    pub v2_from: Option<i64>,
    /// Khoá đã ký đầu chuỗi.
    pub key_id: Option<Uuid>,
    /// Chữ ký của đầu chuỗi: khách, số thứ tự, mã băm, điểm chuyển, mốc neo của đoạn đã xoá.
    pub mac: Option<String>,
    /// Số thứ tự của dòng cuối đã xoá theo thời hạn lưu (`crate::retention`); trống: chưa xoá dòng nào.
    pub pruned_to: Option<i64>,
    /// Mã băm chuỗi (`chain_hash`) của dòng đó: dòng kế tiếp nối sau mã này.
    pub pruned_hash: Option<String>,
}

/// Bảng `audit_forgotten`: bằng chứng tài khoản `subject` (`auth.user:<id>`, subject của event xoá tài khoản) đã bị xoá
/// ở khách `tenant_id` — hay, với `subject` `audit.entry:<id>`, bằng chứng bỏ dữ liệu riêng dòng đó
/// (`crate::forgotten::entry_proof`, bản nâng cấp `u0003_unkeyed_hashes`; xoá cùng dòng khi dọn theo thời hạn) —, ghi lúc dòng xoá tài khoản trong chuỗi bị dọn theo thời hạn lưu (hay lúc dòng đã bỏ dữ liệu
/// được chép sang khách nhận khi tách / gộp). Giữ mãi, không bị dọn theo thời hạn lưu: event tới rất muộn
/// về tài khoản đó vẫn được ghi như đã bỏ dữ liệu, và kiểm chuỗi vẫn nhận các dòng đã bỏ dữ liệu sau khi dòng xoá đã bị
/// dọn. Ký HMAC (khách, id khoá, subject) bằng khoá chuỗi của khách: kẻ chỉ ghi được database không thêm được bằng
/// chứng giả để "hợp thức hoá" việc bỏ dữ liệu của dòng khác. Khoá chính là (`tenant_id`, `subject`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_forgotten", scope = tenant)]
pub(crate) struct ForgottenSubject {
    pub tenant_id: TenantKey,
    pub subject: String,
    /// Khoá chuỗi đã ký bằng chứng.
    pub key_id: Uuid,
    pub mac: String,
    pub created_at: Timestamp,
}

/// Bảng `audit_verification`: mỗi khách một dòng, kết quả lần kiểm chuỗi gần nhất (job `audit.verify_chain`) và lần yêu
/// cầu kiểm đang chờ. Kết quả ký HMAC (khách, mọi cột kết quả) bằng khoá chuỗi của khách: kẻ chỉ ghi được database không
/// sửa được "bị sửa" thành "nguyên vẹn". Khoá chính là `tenant_id`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_verification", scope = tenant)]
pub(crate) struct Verification {
    pub tenant_id: TenantKey,
    /// Lần yêu cầu kiểm gần nhất chưa chạy xong; trống: không có lần nào đang chờ.
    pub requested_at: Option<Timestamp>,
    pub requested_by: Option<Uuid>,
    /// Lúc lần kiểm gần nhất chạy xong; trống: chưa kiểm lần nào.
    pub checked_at: Option<Timestamp>,
    /// `intact` / `broken`.
    pub status: Option<String>,
    pub entries: i64,
    pub removed_before: Option<i64>,
    pub broken_sequence: Option<i64>,
    pub broken_entry_id: Option<Uuid>,
    pub reason: Option<String>,
    pub checkpoint_sequence: Option<i64>,
    /// Khoá chuỗi đã ký kết quả.
    pub key_id: Option<Uuid>,
    pub mac: Option<String>,
}
