//! Ba bảng OAuth trên lớp `db` của kernel (D-20261126-kernel-data-layer). Khoá chính (`tenant_id`, `id`). Entity SeaORM
//! cũ ở [`legacy`] chỉ cho [`revoke_user_grants_in`](super::revoke_user_grants_in) — bên gọi (khoá, xoá tài khoản,
//! đăng xuất khắp nơi) còn truyền transaction SeaORM; gỡ khi các vùng đó chuyển (bước 71 G2).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Client đăng ký động (RFC 7591), ở khách nền tảng (`auth_oauth_clients`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oauth_clients", scope = tenant)]
pub(crate) struct ClientRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub client_id: String,
    pub client_name: String,
    /// JSON: danh sách `redirect_uris`.
    pub redirect_uris: String,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// Một lần người dùng duyệt một client (`auth_oauth_grants`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oauth_grants", scope = tenant)]
pub(crate) struct GrantRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub user_id: Uuid,
    pub client_id: String,
    pub client_name: String,
    pub registration: String,
    pub redirect_uri: String,
    pub resource: String,
    pub code_challenge: String,
    /// Permission đã duyệt, cách nhau bằng dấu cách.
    pub scope: String,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    /// Grant cha khi grant này sinh từ đổi token (RFC 8693); `None`: do người duyệt.
    pub parent_grant_id: Option<Uuid>,
    /// Tên agent nhận token đổi (chưa tin, chỉ hiển thị).
    pub actor_name: Option<String>,
}

impl GrantRow {
    /// Danh sách permission đã duyệt.
    pub(crate) fn permissions(&self) -> Vec<String> {
        self.scope.split_whitespace().map(str::to_owned).collect()
    }
}

/// Mã, access token, refresh token của một grant: chỉ dấu vân tay (`auth_oauth_tokens`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oauth_tokens", scope = tenant)]
pub(crate) struct TokenRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub grant_id: Uuid,
    pub kind: String,
    pub token_hash: String,
    pub expires_at: Timestamp,
    pub used_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// Entity SeaORM cũ (xem đầu file).
pub(crate) mod legacy {

    pub(crate) mod grant {
        use autoxide_kernel::time::Timestamp;
        use sea_orm::entity::prelude::*;

        #[sea_orm::model]
        #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
        #[sea_orm(table_name = "auth_oauth_grants")]
        pub struct Model {
            #[sea_orm(primary_key, auto_increment = false)]
            pub tenant_id: Uuid,
            #[sea_orm(primary_key, auto_increment = false)]
            pub id: Uuid,
            pub user_id: Uuid,
            pub client_id: String,
            pub client_name: String,
            pub registration: String,
            pub redirect_uri: String,
            pub resource: String,
            pub code_challenge: String,
            /// Permission đã duyệt, cách nhau bằng dấu cách.
            pub scope: String,
            pub created_at: Timestamp,
            pub expires_at: Timestamp,
            pub last_used_at: Option<Timestamp>,
            pub revoked_at: Option<Timestamp>,
            /// Grant cha khi grant này sinh từ đổi token (RFC 8693); `None`: do người duyệt.
            pub parent_grant_id: Option<Uuid>,
            /// Tên agent nhận token đổi (chưa tin, chỉ hiển thị).
            pub actor_name: Option<String>,
        }

        impl ActiveModelBehavior for ActiveModel {}

        impl autoxide_kernel::tenancy::TenantScoped for Entity {
            fn tenant_column() -> Self::Column {
                Column::TenantId
            }
        }
    }

    pub(crate) mod token {
        use autoxide_kernel::time::Timestamp;
        use sea_orm::entity::prelude::*;

        #[sea_orm::model]
        #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
        #[sea_orm(table_name = "auth_oauth_tokens")]
        pub struct Model {
            #[sea_orm(primary_key, auto_increment = false)]
            pub tenant_id: Uuid,
            #[sea_orm(primary_key, auto_increment = false)]
            pub id: Uuid,
            pub grant_id: Uuid,
            pub kind: String,
            pub token_hash: String,
            pub expires_at: Timestamp,
            pub used_at: Option<Timestamp>,
            pub created_at: Timestamp,
        }

        impl ActiveModelBehavior for ActiveModel {}

        impl autoxide_kernel::tenancy::TenantScoped for Entity {
            fn tenant_column() -> Self::Column {
                Column::TenantId
            }
        }
    }
}
