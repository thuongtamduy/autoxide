//! Bảng `content_site_regions`: đầu trang / chân trang của website (bước 67, D-234).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_site_regions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    /// `header` hay `footer`.
    pub region: String,
    pub locale: String,
    /// `base` hay ID bản chủ đề.
    pub variant_slot: String,
    /// Bố cục đã đăng (công khai).
    pub layout: Option<String>,
    /// Bản nháp đang sửa.
    pub draft_layout: Option<String>,
    pub published_at: Option<Timestamp>,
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

/// Dòng của `content_site_regions` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_site_regions", scope = tenant)]
pub(crate) struct SiteRegionRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    /// `header` hay `footer`.
    pub region: String,
    pub locale: String,
    /// `base` hay ID bản chủ đề.
    pub variant_slot: String,
    /// Bố cục đã đăng (công khai).
    pub layout: Option<String>,
    /// Bản nháp đang sửa.
    pub draft_layout: Option<String>,
    pub published_at: Option<Timestamp>,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for SiteRegionRow {
    fn from(row: Model) -> Self {
        SiteRegionRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            region: row.region,
            locale: row.locale,
            variant_slot: row.variant_slot,
            layout: row.layout,
            draft_layout: row.draft_layout,
            published_at: row.published_at,
            updated_by: row.updated_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<SiteRegionRow> for Model {
    fn from(row: SiteRegionRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            region: row.region,
            locale: row.locale,
            variant_slot: row.variant_slot,
            layout: row.layout,
            draft_layout: row.draft_layout,
            published_at: row.published_at,
            updated_by: row.updated_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
