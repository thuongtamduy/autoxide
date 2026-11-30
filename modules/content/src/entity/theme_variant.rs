//! Bảng `content_theme_variants`: bản chủ đề theo lịch của một website (bước 67, D-234).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_theme_variants")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    pub name: String,
    /// Object JSON: token ghi đè.
    pub overrides: String,
    pub effect: Option<String>,
    pub effect_intensity: Option<String>,
    /// Object JSON: lịch (`theme::schedule`).
    pub schedule: String,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub priority: i32,
    pub status: String,
    pub preset_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_theme_variants` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_theme_variants", scope = tenant)]
pub(crate) struct ThemeVariantRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    pub name: String,
    /// Object JSON: token ghi đè.
    pub overrides: String,
    pub effect: Option<String>,
    pub effect_intensity: Option<String>,
    /// Object JSON: lịch (`theme::schedule`).
    pub schedule: String,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub priority: i32,
    pub status: String,
    pub preset_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for ThemeVariantRow {
    fn from(row: Model) -> Self {
        ThemeVariantRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            name: row.name,
            overrides: row.overrides,
            effect: row.effect,
            effect_intensity: row.effect_intensity,
            schedule: row.schedule,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            priority: row.priority,
            status: row.status,
            preset_key: row.preset_key,
            created_by: row.created_by,
            updated_by: row.updated_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<ThemeVariantRow> for Model {
    fn from(row: ThemeVariantRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            name: row.name,
            overrides: row.overrides,
            effect: row.effect,
            effect_intensity: row.effect_intensity,
            schedule: row.schedule,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            priority: row.priority,
            status: row.status,
            preset_key: row.preset_key,
            created_by: row.created_by,
            updated_by: row.updated_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
