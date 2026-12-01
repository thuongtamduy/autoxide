//! Bảng `content_translation_requests`: yêu cầu dịch một mục bằng AI (D-109), chạy bằng job.

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_translation_requests")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub source_entry_id: Uuid,
    /// Revision của bản gốc được ghim lúc yêu cầu: sửa bản gốc sau đó không đổi bản dịch này.
    pub source_revision_id: Uuid,
    pub target_locale: String,
    /// Bản dịch đã có lúc yêu cầu (sẽ được cập nhật); `NULL`: tạo mới.
    pub target_entry_id: Option<Uuid>,
    /// `updated_at` của bản dịch lúc yêu cầu: khác lúc ghi thì có người đã sửa — không ghi đè.
    pub target_updated_at: Option<Timestamp>,
    /// `queued`, `running`, `succeeded`, `failed`.
    pub status: String,
    /// `<nguồn>:<ngôn ngữ>` khi đang chờ hay đang chạy, `NULL` khi xong: unique index chặn hai
    /// yêu cầu cùng lúc cho một cặp (hai `NULL` không trùng nhau trên cả SQLite và Postgres).
    pub active_key: Option<String>,
    /// Mã lỗi khi `failed`.
    pub error_code: Option<String>,
    /// Bản dịch đã tạo hay cập nhật khi `succeeded`.
    pub result_entry_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub created_by_api_key_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_translation_requests` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_translation_requests", scope = tenant)]
pub(crate) struct TranslationRequestRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub source_entry_id: Uuid,
    /// Revision của bản gốc được ghim lúc yêu cầu: sửa bản gốc sau đó không đổi bản dịch này.
    pub source_revision_id: Uuid,
    pub target_locale: String,
    /// Bản dịch đã có lúc yêu cầu (sẽ được cập nhật); `NULL`: tạo mới.
    pub target_entry_id: Option<Uuid>,
    /// `updated_at` của bản dịch lúc yêu cầu: khác lúc ghi thì có người đã sửa — không ghi đè.
    pub target_updated_at: Option<Timestamp>,
    /// `queued`, `running`, `succeeded`, `failed`.
    pub status: String,
    /// `<nguồn>:<ngôn ngữ>` khi đang chờ hay đang chạy, `NULL` khi xong: unique index chặn hai
    /// yêu cầu cùng lúc cho một cặp (hai `NULL` không trùng nhau trên cả SQLite và Postgres).
    pub active_key: Option<String>,
    /// Mã lỗi khi `failed`.
    pub error_code: Option<String>,
    /// Bản dịch đã tạo hay cập nhật khi `succeeded`.
    pub result_entry_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub created_by_api_key_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for TranslationRequestRow {
    fn from(row: Model) -> Self {
        TranslationRequestRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            source_entry_id: row.source_entry_id,
            source_revision_id: row.source_revision_id,
            target_locale: row.target_locale,
            target_entry_id: row.target_entry_id,
            target_updated_at: row.target_updated_at,
            status: row.status,
            active_key: row.active_key,
            error_code: row.error_code,
            result_entry_id: row.result_entry_id,
            created_by: row.created_by,
            created_by_api_key_id: row.created_by_api_key_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<TranslationRequestRow> for Model {
    fn from(row: TranslationRequestRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            source_entry_id: row.source_entry_id,
            source_revision_id: row.source_revision_id,
            target_locale: row.target_locale,
            target_entry_id: row.target_entry_id,
            target_updated_at: row.target_updated_at,
            status: row.status,
            active_key: row.active_key,
            error_code: row.error_code,
            result_entry_id: row.result_entry_id,
            created_by: row.created_by,
            created_by_api_key_id: row.created_by_api_key_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
