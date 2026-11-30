//! Bảng của API key trên lớp `db` của kernel (D-20261126-kernel-data-layer). Chỉ dùng trong module này.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một dòng của `auth_api_key`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_api_key", scope = tenant)]
pub(crate) struct KeyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub name: String,
    pub prefix: String,
    pub key_hash: String,
    pub expires_at: Option<Timestamp>,
    /// Dải IP được gọi, CIDR cách nhau bằng dấu phẩy (bước 54); NULL: mọi địa chỉ.
    pub allowed_ips: Option<String>,
    /// Key này thay key nào khi xoay vòng (bước 54); NULL: tạo mới.
    pub rotated_from: Option<Uuid>,
    /// Nút của hàng rào (bước 34); nút gốc = không rào. Luôn có giá trị.
    pub org_id: Option<Uuid>,
    pub last_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    /// `human`, `agent` hay `service` (bước 51 P12).
    pub kind: String,
    /// `active` hay `pending` (chờ quản trị duyệt, bước 54).
    pub status: String,
    /// Người duyệt và lúc duyệt; NULL khi key không cần duyệt.
    pub approved_by: Option<Uuid>,
    pub approved_at: Option<Timestamp>,
}

/// Một permission đã trao cho một key (`auth_api_key_permission`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_api_key_permission", scope = tenant)]
pub(crate) struct KeyPermissionRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub api_key_id: Uuid,
    pub permission: String,
}

/// Entity SeaORM của `auth_api_key`, chỉ cho [`revoke_all_in`](super::revoke_all_in): bên gọi nó (đặt lại mật khẩu,
/// khoá tài khoản, SCIM, link đăng nhập) còn ở đường cũ và truyền transaction SeaORM. Gỡ khi các vùng đó chuyển sang
/// handle của kernel.
pub(crate) mod legacy {
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "auth_api_key")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        pub user_id: Uuid,
        pub name: String,
        pub prefix: String,
        pub key_hash: String,
        pub expires_at: Option<Timestamp>,
        pub allowed_ips: Option<String>,
        pub rotated_from: Option<Uuid>,
        pub org_id: Option<Uuid>,
        pub last_used_at: Option<Timestamp>,
        pub created_at: Timestamp,
        pub kind: String,
        pub status: String,
        pub approved_by: Option<Uuid>,
        pub approved_at: Option<Timestamp>,
    }

    impl ActiveModelBehavior for ActiveModel {}

    impl autoxide_kernel::tenancy::TenantScoped for Entity {
        fn tenant_column() -> Self::Column {
            Column::TenantId
        }
    }
}
