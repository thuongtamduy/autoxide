//! Bảng `content_site_health`: lần kiểm sức khoẻ gần nhất của một website (bước 67).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_site_health")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    /// JSON: danh sách phát hiện.
    pub findings: String,
    pub findings_count: i32,
    pub checked_by: Option<Uuid>,
    pub checked_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_site_health` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_site_health", scope = tenant)]
pub(crate) struct SiteHealthRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    /// JSON: danh sách phát hiện.
    pub findings: String,
    pub findings_count: i32,
    pub checked_by: Option<Uuid>,
    pub checked_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for SiteHealthRow {
    fn from(row: Model) -> Self {
        SiteHealthRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            findings: row.findings,
            findings_count: row.findings_count,
            checked_by: row.checked_by,
            checked_at: row.checked_at,
        }
    }
}

impl From<SiteHealthRow> for Model {
    fn from(row: SiteHealthRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            findings: row.findings,
            findings_count: row.findings_count,
            checked_by: row.checked_by,
            checked_at: row.checked_at,
        }
    }
}
