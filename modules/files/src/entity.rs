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

/// Một lượt tải lên: file sẽ thành khi hoàn tất (`uploads.rs`), cùng ID. Khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_uploads", scope = tenant)]
pub(crate) struct UploadRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    /// Loại đã khai (chuẩn hoá); file mang loại thật đọc từ nội dung lúc hoàn tất (`sniff.rs`).
    pub content_type: String,
    pub size: i64,
    pub part_size: i64,
    pub part_count: i64,
    /// SHA-256 (hex) của cả file nếu client khai lúc bắt đầu.
    pub sha256: Option<String>,
    /// Nơi client gửi nội dung: [`TARGET_SERVER`] hay [`TARGET_STORAGE`].
    pub target: String,
    /// Đích ở nơi lưu ([`TARGET_STORAGE`]): object tạm `files-parts/<id>/<…>` nhận nội dung, rồi được chép (đã
    /// kiểm) sang chỗ cuối `files/<id>`.
    pub storage_key: Option<String>,
    /// ID của multipart upload ở nơi lưu (file nhiều phần, [`TARGET_STORAGE`]).
    pub multipart_id: Option<String>,
    /// [`UPLOAD_PENDING`], [`UPLOAD_COMPLETING`], [`UPLOAD_COMPLETED`] hay [`UPLOAD_FAILED`].
    pub status: String,
    /// File đã tạo khi hoàn tất (cùng ID với lượt).
    pub file_id: Option<Uuid>,
    /// `code` của lỗi khiến lượt hỏng ([`UPLOAD_FAILED`]).
    pub error: Option<String>,
    pub created_at: Timestamp,
    /// `pending`: hạn gửi nội dung và hoàn tất; `completing`: hạn của việc hoàn tất.
    pub expires_at: Timestamp,
    pub completed_at: Option<Timestamp>,
}

/// Client gửi nội dung về chính máy chủ này (nơi lưu là ổ đĩa): từng phần qua link có token ký.
pub(crate) const TARGET_SERVER: &str = "server";
/// Client gửi thẳng lên nơi lưu (S3 và dịch vụ tương thích) qua link ký sẵn của nó.
pub(crate) const TARGET_STORAGE: &str = "storage";

/// Đang nhận nội dung.
pub(crate) const UPLOAD_PENDING: &str = "pending";
/// Đang hoàn tất (một lệnh hoàn tất đã nhận việc, job dự phòng chờ sẵn); không nhận nội dung, không huỷ được.
pub(crate) const UPLOAD_COMPLETING: &str = "completing";
/// File đã tạo (`file_id`).
pub(crate) const UPLOAD_COMPLETED: &str = "completed";
/// Hỏng hẳn (nội dung không khớp, loại không nhận, nơi lưu lỗi kéo dài): nội dung đã xoá, hạn mức đã trả.
pub(crate) const UPLOAD_FAILED: &str = "failed";

/// Một phần đã nhận của lượt gửi về máy chủ ([`TARGET_SERVER`]). Nội dung ở khoá [`part_key`]`(upload_id, id)`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_upload_parts", scope = tenant)]
pub(crate) struct PartRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub upload_id: Uuid,
    /// Số thứ tự, từ 1.
    pub number: i64,
    pub size: i64,
    pub sha256: String,
    pub created_at: Timestamp,
}

/// Thư mục chứa nội dung tạm của lượt `upload` (phần gửi về máy chủ, object tạm trên S3). Ngoài `files/`: job dọn
/// mồ côi đối chiếu thư mục này với lượt còn sống.
pub(crate) fn parts_prefix(upload: Uuid) -> String {
    format!("files-parts/{upload}/")
}

/// Khoá nội dung tạm `id` của lượt `upload` (một phần, hay object tạm trên S3): mỗi lần gửi một khoá mới, nên gửi lại
/// không bao giờ ghi đè nội dung mà lệnh hoàn tất đang đọc.
pub(crate) fn part_key(upload: Uuid, id: Uuid) -> String {
    format!("{}{id}", parts_prefix(upload))
}
