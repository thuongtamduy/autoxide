//! Bảng mặt điều khiển `address_dataset`, `address_unit` (không có `tenant_id`), qua lớp `db` của kernel.
//! Chỉ dùng trong module này.

use autoxide_kernel::db::Record;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một bộ dữ liệu đã nhập (một văn bản gốc).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "address_dataset", scope = global)]
pub(crate) struct Dataset {
    #[record(primary_key)]
    pub id: Uuid,
    pub country: String,
    /// Ngày bộ dữ liệu có hiệu lực (`YYYY-MM-DD`).
    pub effective_from: String,
    /// Văn bản gốc, vd "QĐ 19/2025/QĐ-TTg".
    pub title: String,
    pub source_url: String,
    pub retrieved_on: String,
    pub sha256: String,
    pub province_count: i32,
    pub commune_count: i32,
    pub imported_at: Timestamp,
}

/// Một đơn vị hành chính trong một khoảng hiệu lực.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "address_unit", scope = global)]
pub(crate) struct Unit {
    #[record(primary_key)]
    pub id: Uuid,
    pub country: String,
    /// 1: tỉnh; 2: xã.
    pub level: i32,
    /// Mã của văn bản (giữ số 0 đầu: lưu chuỗi).
    pub code: String,
    pub name: String,
    /// `search::fold(name)`: tìm không dấu.
    pub name_folded: String,
    pub kind: String,
    pub parent_code: Option<String>,
    pub valid_from: String,
    pub valid_to: Option<String>,
    pub dataset_id: Uuid,
}

/// Một file bảng đổi đơn vị cũ → mới đã nhập (nguồn, SHA-256 của `mappings.csv`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "address_mapping_set", scope = global)]
pub(crate) struct MappingSet {
    #[record(primary_key)]
    pub id: Uuid,
    pub country: String,
    /// Ngày các đơn vị mới có hiệu lực (`YYYY-MM-DD`).
    pub effective_from: String,
    pub title: String,
    pub source_url: String,
    /// SHA-256 của file gốc (xlsx) mà `mappings.csv` được chuyển ra.
    pub source_sha256: String,
    pub retrieved_on: String,
    /// SHA-256 của `mappings.csv`: nhập lại cùng nội dung thì bỏ qua.
    pub sha256: String,
    pub row_count: i32,
    pub imported_at: Timestamp,
}

/// Một cặp (đơn vị cũ, đơn vị mới): quan hệ nhiều–nhiều, mỗi cặp một dòng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "address_unit_mapping", scope = global)]
pub(crate) struct UnitMapping {
    #[record(primary_key)]
    pub id: Uuid,
    pub country: String,
    /// Vị trí dòng trong file nguồn: thứ tự tự nhiên cho keyset (cột sắp phải NOT NULL).
    pub seq: i32,
    pub old_province_code: String,
    pub old_province_name: String,
    pub old_district_code: String,
    pub old_district_name: String,
    /// Rỗng khi nguồn chỉ nêu huyện cũ (huyện đảo thành đặc khu, khu vực không có xã cũ).
    pub old_commune_code: Option<String>,
    pub old_commune_name: Option<String>,
    pub new_province_code: String,
    pub new_commune_code: String,
    pub new_commune_name: String,
    /// `whole` hay `partial`.
    pub portion: String,
    pub note: String,
    pub set_id: Uuid,
}
