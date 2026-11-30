//! Bảng `auth_totp` và `auth_recovery_code`: bản ghi của lớp `db` (D-20261126-kernel-data-layer) cho vùng MFA, và
//! entity SeaORM cũ cho phần chưa chuyển của module (`legacy.rs`, vai trò, người dùng, OIDC) — gỡ khi các phần đó
//! chuyển.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một dòng của `auth_totp`: secret TOTP (đã mã hoá) của một người dùng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_totp", scope = tenant)]
pub(crate) struct TotpRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub secret: String,
    pub confirmed_at: Option<Timestamp>,
    pub last_used_step: Option<i64>,
    pub created_at: Timestamp,
}

/// Một dòng của `auth_recovery_code`: SHA-256 của một mã khôi phục.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_recovery_code", scope = tenant)]
pub(crate) struct RecoveryCodeRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub code_hash: String,
    pub used_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

pub(crate) mod totp {
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "auth_totp")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        /// Khách sở hữu dòng (bước 33).
        pub tenant_id: Uuid,
        pub user_id: Uuid,
        pub secret: String,
        pub confirmed_at: Option<Timestamp>,
        pub last_used_step: Option<i64>,
        pub created_at: Timestamp,
    }

    impl ActiveModelBehavior for ActiveModel {}

    impl autoxide_kernel::tenancy::TenantScoped for Entity {
        fn tenant_column() -> Self::Column {
            Column::TenantId
        }
    }
}

pub(crate) mod recovery_code {
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "auth_recovery_code")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        /// Khách sở hữu dòng (bước 33).
        pub tenant_id: Uuid,
        pub user_id: Uuid,
        pub code_hash: String,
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
