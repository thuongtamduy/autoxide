//! Bảng `files_file` (lớp `db` của kernel).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một file đã lưu. `soft_delete`: xoá là đưa vào thùng rác, nội dung còn ở nơi lưu tới khi xoá vĩnh viễn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_file", scope = tenant, soft_delete)]
pub(crate) struct FileRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu file: handle `tenant.db()` tự lọc theo cột này.
    pub tenant_id: TenantKey,
    pub owner_id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size: i64,
    pub sha256: String,
    pub created_at: Timestamp,
    /// Kết quả quét virus: [`SCAN_UNSCANNED`], [`SCAN_PENDING`], [`SCAN_CLEAN`], [`SCAN_INFECTED`] hay
    /// [`SCAN_FAILED`] (`scan.rs`). Chỉ `clean` và `unscanned` tải xuống được.
    pub scan_status: String,
    /// Tên mẫu virus máy quét báo (file `infected`), hay lý do quét hỏng (`scan_failed`).
    pub scan_threat: Option<String>,
    /// Lúc có kết quả quét gần nhất.
    pub scanned_at: Option<Timestamp>,
    /// Mã của lần yêu cầu quét gần nhất (mỗi lần tải lên / quét lại một mã mới); job quét mang mã này, nên kết quả
    /// của một lần quét cũ không bao giờ ghi đè lần mới. `None`: không quét.
    pub scan_id: Option<Uuid>,
    /// Lúc file vào thùng rác; `None`: còn sống.
    pub deleted_at: Option<Timestamp>,
    /// Người đưa file vào thùng rác.
    pub deleted_by: Option<Uuid>,
}

impl FileRow {
    /// Khoá của nội dung ở nơi lưu.
    pub(crate) fn storage_key(&self) -> String {
        storage_key(self.id)
    }

    /// `ETag` của nội dung: SHA-256 trong ngoặc kép.
    pub(crate) fn etag(&self) -> String {
        format!("\"{}\"", self.sha256)
    }
}

/// Không quét: máy quét chưa cấu hình lúc tải lên. Dùng được như thường.
pub(crate) const SCAN_UNSCANNED: &str = "unscanned";
/// Đang chờ máy quét: chưa tải xuống được.
pub(crate) const SCAN_PENDING: &str = "pending_scan";
/// Máy quét không thấy gì.
pub(crate) const SCAN_CLEAN: &str = "clean";
/// Máy quét thấy virus: cách ly — không ai tải xuống được, người quản lý xem và xoá.
pub(crate) const SCAN_INFECTED: &str = "infected";
/// Quét hỏng hẳn (hết lượt thử, hay máy quét từ chối file): chưa tải xuống được; người quản lý quét lại.
pub(crate) const SCAN_FAILED: &str = "scan_failed";

pub(crate) fn storage_key(id: Uuid) -> String {
    format!("files/{id}")
}

/// Một upload session: file sẽ thành khi hoàn tất (`sessions.rs`). Khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_upload_sessions", scope = tenant)]
pub(crate) struct SessionRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size: i64,
    pub part_size: i64,
    pub part_count: i64,
    /// SHA-256 (hex) của cả file nếu client khai lúc bắt đầu.
    pub sha256: Option<String>,
    /// [`SESSION_PENDING`], [`SESSION_COMPLETING`], [`SESSION_COMPLETED`] hay [`SESSION_FAILED`].
    pub status: String,
    /// File đã tạo khi hoàn tất (cùng ID với phiên).
    pub file_id: Option<Uuid>,
    /// `code` của lỗi lần hoàn tất gần nhất (phiên quay lại `pending` hay thành `failed`).
    pub error: Option<String>,
    /// Số lần hoàn tất ra file sai SHA-256 đã khai; tới [`MAX_MISMATCHES`] thì phiên thành `failed`.
    pub mismatches: i64,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub completed_at: Option<Timestamp>,
}

/// Số lần hoàn tất sai SHA-256 tối đa: mỗi lần server nối lại cả file, nên không cho lặp mãi.
pub(crate) const MAX_MISMATCHES: i64 = 3;

/// Đang nhận phần.
pub(crate) const SESSION_PENDING: &str = "pending";
/// Đã đủ phần, job đang nối thành file; không nhận phần, không huỷ được.
pub(crate) const SESSION_COMPLETING: &str = "completing";
/// File đã tạo (`file_id`).
pub(crate) const SESSION_COMPLETED: &str = "completed";
/// Job hoàn tất hỏng hẳn (lỗi nơi lưu kéo dài): phần đã xoá, hạn mức đã trả; bắt đầu phiên mới.
pub(crate) const SESSION_FAILED: &str = "failed";

/// Một phần đã nhận của upload session. Nội dung ở khoá [`part_key`]`(session_id, id)`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_upload_parts", scope = tenant)]
pub(crate) struct PartRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub session_id: Uuid,
    /// Số thứ tự, từ 1.
    pub number: i64,
    pub size: i64,
    pub sha256: String,
    pub created_at: Timestamp,
}

/// Thư mục chứa các phần của phiên `session`. Ngoài `files/`: job dọn mồ côi (đối chiếu `files/<id>` với
/// `files_file`) không đụng tới; phần của phiên do job dọn phiên xoá.
pub(crate) fn parts_prefix(session: Uuid) -> String {
    format!("files-parts/{session}/")
}

/// Khoá nội dung của phần `part` thuộc phiên `session`: mỗi lần gửi một khoá mới, nên gửi lại một phần không bao
/// giờ ghi đè nội dung mà phần đã nhận (hay lệnh hoàn tất đang đọc) đang dùng.
pub(crate) fn part_key(session: Uuid, part: Uuid) -> String {
    format!("{}{part}", parts_prefix(session))
}
