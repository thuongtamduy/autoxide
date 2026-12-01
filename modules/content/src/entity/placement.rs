//! Bảng `content_placements`: vị trí hiển thị banner theo khoá (bước 55, D-236).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_placements")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub key: String,
    pub name: String,
    pub description: String,
    pub max_items: i32,
    /// `site` (hay `seller_store`, D-233).
    pub audience: String,
    /// `single`, `carousel`, `grid`, `stack`, `strip`, `popup`.
    pub display: String,
    /// JSON object, theo `display`.
    pub display_settings: String,
    /// `image`, `text`, `any`.
    pub accepts: String,
    pub ratio_w: Option<i32>,
    pub ratio_h: Option<i32>,
    pub mobile_ratio_w: Option<i32>,
    pub mobile_ratio_h: Option<i32>,
    pub min_width: Option<i32>,
    pub min_height: Option<i32>,
    /// `all`, `desktop`, `mobile`.
    pub devices: String,
    /// JSON mảng loại trang.
    pub page_kinds: String,
    pub preset_key: Option<String>,
    pub active: bool,
    pub created_at: Timestamp,
    /// Phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_placements` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_placements", scope = tenant)]
pub(crate) struct PlacementRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub key: String,
    pub name: String,
    pub description: String,
    pub max_items: i32,
    /// `site` (hay `seller_store`, D-233).
    pub audience: String,
    /// `single`, `carousel`, `grid`, `stack`, `strip`, `popup`.
    pub display: String,
    /// JSON object, theo `display`.
    pub display_settings: String,
    /// `image`, `text`, `any`.
    pub accepts: String,
    pub ratio_w: Option<i32>,
    pub ratio_h: Option<i32>,
    pub mobile_ratio_w: Option<i32>,
    pub mobile_ratio_h: Option<i32>,
    pub min_width: Option<i32>,
    pub min_height: Option<i32>,
    /// `all`, `desktop`, `mobile`.
    pub devices: String,
    /// JSON mảng loại trang.
    pub page_kinds: String,
    pub preset_key: Option<String>,
    pub active: bool,
    pub created_at: Timestamp,
    /// Phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for PlacementRow {
    fn from(row: Model) -> Self {
        PlacementRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            key: row.key,
            name: row.name,
            description: row.description,
            max_items: row.max_items,
            audience: row.audience,
            display: row.display,
            display_settings: row.display_settings,
            accepts: row.accepts,
            ratio_w: row.ratio_w,
            ratio_h: row.ratio_h,
            mobile_ratio_w: row.mobile_ratio_w,
            mobile_ratio_h: row.mobile_ratio_h,
            min_width: row.min_width,
            min_height: row.min_height,
            devices: row.devices,
            page_kinds: row.page_kinds,
            preset_key: row.preset_key,
            active: row.active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<PlacementRow> for Model {
    fn from(row: PlacementRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            key: row.key,
            name: row.name,
            description: row.description,
            max_items: row.max_items,
            audience: row.audience,
            display: row.display,
            display_settings: row.display_settings,
            accepts: row.accepts,
            ratio_w: row.ratio_w,
            ratio_h: row.ratio_h,
            mobile_ratio_w: row.mobile_ratio_w,
            mobile_ratio_h: row.mobile_ratio_h,
            min_width: row.min_width,
            min_height: row.min_height,
            devices: row.devices,
            page_kinds: row.page_kinds,
            preset_key: row.preset_key,
            active: row.active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
