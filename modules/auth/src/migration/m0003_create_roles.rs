//! Bảng role: `auth_role`, permission của role (`auth_role_permission`) và role của
//! người dùng (`auth_user_role`). Tạo sẵn role `admin` có mọi permission.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{DataStep, ForeignKey, ForeignKeyAction, Index, Plan, Table};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_create_roles"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_role")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("name", 64))
                .column(schema::string_len("description", 500))
                // `true`: role có mọi permission, kể cả permission thêm sau. Chỉ
                // role `admin` dựng sẵn mang cờ này; API không cho đặt.
                .column(schema::boolean("all_permissions"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_table(
            Table::new("auth_role_permission")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("role_id"))
                .column(schema::string_len("permission", 200))
                .foreign_key(
                    ForeignKey::new("auth_role_permission_role_fk")
                        .from("auth_role_permission", ["role_id"])
                        .to("auth_role", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_table(
            Table::new("auth_user_role")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                .column(schema::uuid("role_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_user_role_user_fk")
                        .from("auth_user_role", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .foreign_key(
                    ForeignKey::new("auth_user_role_role_fk")
                        .from("auth_user_role", ["role_id"])
                        .to("auth_role", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(Index::unique("auth_role_name_unique").on("auth_role", ["name"]));
        plan.create_index(
            Index::unique("auth_role_permission_unique")
                .on("auth_role_permission", ["role_id", "permission"]),
        );
        plan.create_index(
            Index::unique("auth_user_role_unique").on("auth_user_role", ["user_id", "role_id"]),
        );
        // Tra "ai có role này" (đếm admin) mà không quét cả bảng.
        plan.create_index(Index::new("auth_user_role_role_idx").on("auth_user_role", ["role_id"]));
        plan.data(SeedAdmin);
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["auth_user_role", "auth_role_permission", "auth_role"] {
            plan.drop_table(table);
        }
    }
}

/// Tạo role `admin` dựng sẵn (mọi permission).
struct SeedAdmin;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for SeedAdmin {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let now = Timestamp::now();
        db.sql(
            "INSERT INTO auth_role (id, name, description, all_permissions, created_at, updated_at) \
             VALUES (:id, :name, :description, :all_permissions, :created_at, :updated_at)",
        )
        .bind("id", Uuid::now_v7())
        .bind("name", "admin".to_owned())
        .bind(
            "description",
            "Every permission, including permissions added later. Built in: cannot be changed or \
             deleted."
                .to_owned(),
        )
        .bind("all_permissions", true)
        .bind("created_at", now)
        .bind("updated_at", now)
        .execute()
        .await?;
        Ok(())
    }
}
