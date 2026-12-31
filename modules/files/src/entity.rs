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
    /// Lúc dữ liệu trả về đổi gần nhất — đổi tên hay kết quả quét (lúc tạo nếu chưa đổi): phiên bản cho `ETag` /
    /// `If-Match`. Mọi chỗ ghi đổi tên hay cột quét phải đặt lại cột này, không thì client nhận 304 trên dữ liệu cũ.
    pub updated_at: Timestamp,
    /// `search::word_key(name)`: tìm theo tên (theo từ, không dấu), có chỉ mục "chứa" của kernel. Ghi cùng câu lệnh
    /// với `name`.
    pub search_text: String,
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
    /// Lúc file được đánh dấu công khai (`public.rs`): ai cũng tải được ở địa chỉ công khai ổn định. `None`: không
    /// công khai. Xoá về `None` khi file vào thùng rác hay bị cách ly (cùng lúc với thu hồi link chia sẻ).
    pub published_at: Option<Timestamp>,
    /// Từ lúc nào file bị giữ lại, không mở cho người chưa đăng nhập dù còn dấu công khai hay link chia sẻ, vì bản ghi
    /// giữ nó đang bị ẩn (`takedown.rs`). `None`: không bị giữ lại. Tính sẵn từ liên kết, dưới khoá dòng file, nên tải
    /// công khai không phải hỏi thêm bảng liên kết.
    pub withheld_at: Option<Timestamp>,
    /// Rộng / cao của ảnh theo pixel, đúng chiều người xem thấy (`dimensions.rs`), có cùng lúc cả hai; `None`: không phải ảnh,
    /// ảnh loại máy chủ không đọc được, hay chưa đọc (`measured`). Đọc lúc file được lưu; ảnh lưu trước khi có `measured` thì do
    /// job mỗi giờ điền, đặt lại `updated_at` vì API của file trả hai số này.
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Lúc file tự bị xoá hẳn (`stored.rs`); `None`: không tự xoá. Đặt lúc lưu; chỉ đổi khi file
    /// phải mất cùng tài khoản một người (`stored::erased_with_account`).
    pub expires_at: Option<Timestamp>,
    /// Máy chủ đã tìm kích thước của file (`Some(true)`, kể cả khi không có gì để đọc); `None`: chưa; `Some(false)`: nơi lưu lỗi,
    /// thử lại từ `measure_again_at` (chỉ có giá trị ở trường hợp này).
    pub measured: Option<bool>,
    pub measure_again_at: Option<Timestamp>,
    /// Chữ thay cho ảnh (`alt`), người ta viết.
    pub alt_text: Option<String>,
    /// Nhãn, mỗi dòng một nhãn, đã sắp (`labels.rs`); `None`: không nhãn nào. Để mọi câu trả lời về file có nhãn mà không
    /// hỏi thêm bảng; [`LabelRow`] là cùng các nhãn đó để tìm. Đổi hai chỗ trong cùng transaction, dưới khoá dòng file.
    pub labels: Option<String>,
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

/// Một link chia sẻ công khai của một file (`share.rs`): ai có link thì tải được file, không cần đăng nhập, tới khi
/// hết hạn, hết lượt hay bị thu hồi. Chỉ lưu băm của token (`token_hash`), không bao giờ lưu token thô. Khoá chính
/// (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_share_links", scope = tenant)]
pub(crate) struct ShareLinkRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub file_id: Uuid,
    /// SHA-256 (base64url, 43 ký tự) của phần thô của token (`secret::sha256`).
    pub token_hash: String,
    /// Người tạo link. Chỉ giữ ID, không foreign key sang module `auth`.
    pub created_by: Uuid,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    /// Số lượt tải tối đa; `None`: không giới hạn (tới hạn).
    pub max_downloads: Option<i64>,
    /// Số lượt tải đã phục vụ.
    pub downloads: i64,
    pub last_download_at: Option<Timestamp>,
    /// Lúc thu hồi; `None`: chưa. Link cũng bị thu hồi (người làm là hệ thống) khi file vào thùng rác hay bị cách ly.
    pub revoked_at: Option<Timestamp>,
    /// Người thu hồi; `None` khi hệ thống thu hồi.
    pub revoked_by: Option<Uuid>,
}

/// Một ảnh thu nhỏ của file ảnh (`variants.rs`), nội dung ở [`VariantRow::storage_key`], cùng nơi lưu với file
/// gốc. Khoá chính (`tenant_id`, `id`); mỗi file một ảnh mỗi cỡ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_variants", scope = tenant)]
pub(crate) struct VariantRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub file_id: Uuid,
    /// Cạnh dài tối đa đã xin (cỡ cấu hình), theo pixel; ảnh giữ tỉ lệ nên cạnh dài thật bằng đúng số này.
    pub size: i64,
    /// `image/jpeg` (ảnh không trong suốt) hay `image/webp` (có kênh trong suốt).
    pub content_type: String,
    pub bytes: i64,
    pub width: i64,
    pub height: i64,
    /// SHA-256 (hex) của nội dung: `ETag` khi tải.
    pub sha256: String,
    pub created_at: Timestamp,
}

impl VariantRow {
    /// Khoá nội dung: `files-variants/<file>/<cỡ>-<id dòng>` — mỗi dòng một khoá, nên một job dựng trùng cỡ không ghi
    /// đè hay xoá nội dung của dòng đã lưu.
    pub(crate) fn storage_key(&self) -> String {
        format!("{}{}-{}", variants_prefix(self.file_id), self.size, self.id)
    }
}

/// Thư mục chứa ảnh thu nhỏ của file `file`. Ngoài `files/` (khoá `files/<id>` là một file, không làm thư mục được
/// trên ổ đĩa): job dọn mồ côi đối chiếu thư mục này với file còn dòng.
pub(crate) fn variants_prefix(file: Uuid) -> String {
    format!("files-variants/{file}/")
}

/// Liên kết một file với một bản ghi của module khác (`attachments.rs`). Khoá chính (`tenant_id`, `record`,
/// `file_id`): một file gắn vào một bản ghi một lần. Không giữ ai gắn (event `files.file_attached` ghi người làm):
/// bảng không mang dữ liệu cá nhân.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_attachments", scope = tenant)]
pub(crate) struct AttachmentRow {
    pub tenant_id: TenantKey,
    /// Khoá bản ghi `<module>.<loại>:<id>` (`api::RecordKey`). Chỉ giữ chuỗi, không foreign key xuyên module.
    pub record: String,
    pub file_id: Uuid,
    pub created_at: Timestamp,
    /// Module chủ đang ẩn file này ở bản ghi (`takedown.rs`): [`HIDDEN_WITH_RECORD`] hay [`HIDDEN_BY_NAME`]; `None`:
    /// không ẩn.
    pub hidden: Option<String>,
    /// Module chủ cần file này (`keep.rs`): còn liên kết thì không ai xoá được file. `None` là "không".
    pub kept: Option<bool>,
    /// Gắn được chỉ vì file đang công khai, người gắn không có quyền xem file (xem [`Self::is_borrowed`]). `None` là
    /// "không". `false`: từng mượn, rồi được giao khi file không còn chủ — giữ file như mọi bản ghi được giao, nhưng chưa ai
    /// từng cho nó xem bản gốc ([`Self::sees_original`]).
    pub borrowed: Option<bool>,
    /// Khoá module đặt cho file nó tự lưu vào bản ghi này (`stored.rs`): gọi lại cùng khoá thì trả file này. `None`: file gắn
    /// vào bằng `attach`.
    pub stored_key: Option<String>,
}

impl AttachmentRow {
    /// Liên kết này chỉ MƯỢN file: của người tải lên, hay của bản ghi được giao nó khi không còn người tải lên. Bản ghi đọc
    /// được file chừng nào nó còn công khai, không giữ được file khi chủ xoá, và số phận của bản ghi không đóng / mở file.
    /// File không còn chủ lẫn bản ghi nào được giao thì các bản ghi đang mượn thành được giao (`attachments::settle_unowned`).
    pub(crate) fn is_borrowed(&self) -> bool {
        self.borrowed == Some(true)
    }

    /// Bản ghi đọc được bản gốc: người gắn đã xem được file. Còn lại thì chỉ đọc được thứ ai cũng tải được, là ảnh đã bỏ
    /// metadata (`cleaned.rs`), kể cả sau khi tài khoản chủ ảnh đã bị xoá.
    pub(crate) fn sees_original(&self) -> bool {
        self.borrowed.is_none()
    }

    /// Liên kết không phải mượn, viết bằng SQL (ngược của [`Self::is_borrowed`]).
    pub(crate) fn given() -> autoxide_kernel::db::Cond<AttachmentRow> {
        autoxide_kernel::db::Cond::any()
            .with(AttachmentRow::BORROWED.is_null())
            .with(AttachmentRow::BORROWED.eq(Some(false)))
    }

    /// Bản ghi đọc được nội dung `file` qua liên kết này, và liên kết giữ được `file` khi tài khoản người tải lên bị xoá: được
    /// giao, hay mượn một file ai cũng tải được (chủ file thôi công khai, hay một bản ghi khác đang giữ nó lại, thì thôi).
    pub(crate) fn reads(&self, file: &FileRow) -> bool {
        !self.is_borrowed() || (file.published_at.is_some() && file.withheld_at.is_none())
    }

    /// Chủ `file` chưa rút nó lại: file mượn còn dấu công khai, dù một bản ghi đang giữ nó khỏi mắt người lạ. Đủ để giữ làm
    /// chứng cứ.
    pub(crate) fn still_lent(&self, file: &FileRow) -> bool {
        !self.is_borrowed() || file.published_at.is_some()
    }
}

/// Một nhãn của một file (`labels.rs`). Khoá chính (`tenant_id`, `file_id`, `label`). File trong thùng rác giữ nhãn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_labels", scope = tenant)]
pub(crate) struct LabelRow {
    pub tenant_id: TenantKey,
    pub file_id: Uuid,
    pub label: String,
}

/// Bản giữ làm chứng cứ của một file, cho bản ghi `record` của module khác (`evidence.rs`), nội dung riêng ở
/// [`EvidenceRow::storage_key`]. Khoá chính (`tenant_id`, `id`). Không mang ai tải lên hay ai giữ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "files_evidence", scope = tenant)]
pub(crate) struct EvidenceRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub record: String,
    /// File gốc, có thể không còn.
    pub file_id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size: i64,
    pub sha256: String,
    /// Kết quả quét của nội dung này: chép từ file gốc, rồi theo kết quả các lần quét sau của file gốc.
    pub scan_status: String,
    /// Lần quét mà dòng chưa rõ kết quả đang chờ: chỉ kết quả "sạch" của đúng lần đó mở nó (`evidence/scan.rs`). `None`: không biết job nào
    /// sẽ tới, lượt dọn xếp một lần quét mới.
    pub scan_id: Option<Uuid>,
    pub file_created_at: Timestamp,
    pub created_at: Timestamp,
    /// Giữ tới lúc này; `None`: tới khi module bỏ giữ.
    pub held_until: Option<Timestamp>,
}

impl EvidenceRow {
    /// Khoá nội dung. ID của dòng nằm ngay sau thư mục.
    pub(crate) fn storage_key(&self) -> String {
        evidence_key(self.id)
    }
}

pub(crate) fn evidence_key(id: Uuid) -> String {
    format!("files-evidence/{id}")
}

/// Ẩn cùng cả bản ghi: bản ghi khác đang dùng file thì file vẫn mở.
pub(crate) const HIDDEN_WITH_RECORD: &str = "record";
/// Module chủ nêu đích danh file phải ẩn: không mở, dù bản ghi khác đang dùng.
pub(crate) const HIDDEN_BY_NAME: &str = "file";

/// `owner_id` của file mà tài khoản người tải lên đã bị xoá nhưng file được giữ vì gắn vào bản ghi
/// (`attachments.rs`). Không bao giờ là ID của người dùng thật (UUIDv7 không bao giờ bằng 0), và không ai "là chủ" của
/// nó: luật xem file bỏ qua giá trị này (`service::visible`). Giữ cột NOT NULL (đổi sang NULL buộc dựng lại bảng trên
/// SQLite) — API trả `owner_id: null`.
pub(crate) const NO_OWNER: Uuid = Uuid::nil();
