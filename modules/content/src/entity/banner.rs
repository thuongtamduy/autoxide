//! Bảng `content_banners`: banner của một vị trí (bước 55, D-236).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_banners")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub placement_id: Uuid,
    /// Nút sở hữu; gốc (= ID khách) nghĩa là mọi cửa hàng của khách.
    pub org_id: Uuid,
    pub locale: String,
    /// `image` hay `text`.
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub cta_label: String,
    /// Banner chữ: token màu của theme.
    pub tone: Option<String>,
    pub media_id: Option<Uuid>,
    pub mobile_media_id: Option<Uuid>,
    pub alt: String,
    /// JSON mảng loại trang; rỗng = mọi loại của vị trí.
    pub page_kinds: String,
    /// JSON mảng `{kind, id}`; rỗng = mọi trang.
    pub page_targets: String,
    /// `none`, `url` hay một loại của sổ đối tượng.
    pub link_kind: String,
    pub link_url: Option<String>,
    pub link_id: Option<String>,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub position: i32,
    /// `draft`, `active`, `archived`.
    pub status: String,
    pub ai_assisted: bool,
    pub created_by: Option<Uuid>,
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

/// Dòng của `content_banners` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_banners", scope = tenant)]
pub(crate) struct BannerRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub placement_id: Uuid,
    /// Nút sở hữu; gốc (= ID khách) nghĩa là mọi cửa hàng của khách.
    pub org_id: Uuid,
    pub locale: String,
    /// `image` hay `text`.
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub cta_label: String,
    /// Banner chữ: token màu của theme.
    pub tone: Option<String>,
    pub media_id: Option<Uuid>,
    pub mobile_media_id: Option<Uuid>,
    pub alt: String,
    /// JSON mảng loại trang; rỗng = mọi loại của vị trí.
    pub page_kinds: String,
    /// JSON mảng `{kind, id}`; rỗng = mọi trang.
    pub page_targets: String,
    /// `none`, `url` hay một loại của sổ đối tượng.
    pub link_kind: String,
    pub link_url: Option<String>,
    pub link_id: Option<String>,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub position: i32,
    /// `draft`, `active`, `archived`.
    pub status: String,
    pub ai_assisted: bool,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    /// Phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for BannerRow {
    fn from(row: Model) -> Self {
        BannerRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            placement_id: row.placement_id,
            org_id: row.org_id,
            locale: row.locale,
            kind: row.kind,
            title: row.title,
            subtitle: row.subtitle,
            cta_label: row.cta_label,
            tone: row.tone,
            media_id: row.media_id,
            mobile_media_id: row.mobile_media_id,
            alt: row.alt,
            page_kinds: row.page_kinds,
            page_targets: row.page_targets,
            link_kind: row.link_kind,
            link_url: row.link_url,
            link_id: row.link_id,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            position: row.position,
            status: row.status,
            ai_assisted: row.ai_assisted,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<BannerRow> for Model {
    fn from(row: BannerRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            placement_id: row.placement_id,
            org_id: row.org_id,
            locale: row.locale,
            kind: row.kind,
            title: row.title,
            subtitle: row.subtitle,
            cta_label: row.cta_label,
            tone: row.tone,
            media_id: row.media_id,
            mobile_media_id: row.mobile_media_id,
            alt: row.alt,
            page_kinds: row.page_kinds,
            page_targets: row.page_targets,
            link_kind: row.link_kind,
            link_url: row.link_url,
            link_id: row.link_id,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            position: row.position,
            status: row.status,
            ai_assisted: row.ai_assisted,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
