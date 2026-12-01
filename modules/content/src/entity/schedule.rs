//! Bảng `content_schedules`: lịch đăng / gỡ một mục.

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_schedules")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub entry_id: Uuid,
    /// `publish` hoặc `unpublish`.
    pub action: String,
    /// Revision được ghim (lịch đăng).
    pub revision_id: Option<Uuid>,
    pub run_at: Timestamp,
    /// `scheduled`, `running`, `succeeded`, `failed`, `canceled`.
    pub status: String,
    pub error_code: Option<String>,
    pub created_by: Option<Uuid>,
    /// Người xác nhận đã duyệt nội dung do AI tạo lúc đặt lịch; dùng khi lịch chạy.
    pub ai_reviewed_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_schedules` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_schedules", scope = tenant)]
pub(crate) struct ScheduleRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    /// `publish` hoặc `unpublish`.
    pub action: String,
    /// Revision được ghim (lịch đăng).
    pub revision_id: Option<Uuid>,
    pub run_at: Timestamp,
    /// `scheduled`, `running`, `succeeded`, `failed`, `canceled`.
    pub status: String,
    pub error_code: Option<String>,
    pub created_by: Option<Uuid>,
    /// Người xác nhận đã duyệt nội dung do AI tạo lúc đặt lịch; dùng khi lịch chạy.
    pub ai_reviewed_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for ScheduleRow {
    fn from(row: Model) -> Self {
        ScheduleRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            entry_id: row.entry_id,
            action: row.action,
            revision_id: row.revision_id,
            run_at: row.run_at,
            status: row.status,
            error_code: row.error_code,
            created_by: row.created_by,
            ai_reviewed_by: row.ai_reviewed_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<ScheduleRow> for Model {
    fn from(row: ScheduleRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            entry_id: row.entry_id,
            action: row.action,
            revision_id: row.revision_id,
            run_at: row.run_at,
            status: row.status,
            error_code: row.error_code,
            created_by: row.created_by,
            ai_reviewed_by: row.ai_reviewed_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
