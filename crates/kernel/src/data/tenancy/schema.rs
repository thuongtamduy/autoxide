//! Control-plane tables of the multi-tenant part (internal `kernel` module, spec 33 "Data tables"):
//! `kernel_placements`, `kernel_tenants`, `kernel_tenant_domains`. There is no `tenant_id` (class C): they
//! describe the tenants and belong to no tenant. Every database has the same schema, but only
//! the control database has data.
//!
//! The migration seeds the placement `main` (the control database) and the default tenant; the data of an
//! older installation belongs to this tenant.

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{DataStep, Index, Migration, Plan, Table, schema};
use crate::time::Timestamp;

use super::{DEFAULT_TENANT, MAIN_PLACEMENT};

pub(crate) struct CreateTenancy;

fn index(name: &str, table: &str, columns: &[&str], unique: bool) -> Index {
    let index = if unique { Index::unique(name) } else { Index::new(name) };
    index.on(table, columns)
}

impl Migration for CreateTenancy {
    fn name(&self) -> &'static str {
        "m0003_create_tenancy"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_placements")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("name", 63))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("backend", 16))
                // URL kết nối, mã hoá (`sealed:…`); NULL = `DATABASE_URL`.
                .column(schema::text_null("url_sealed"))
                .column(schema::text_null("read_url_sealed"))
                // Nơi lưu file riêng của khách `dedicated` (mã hoá); NULL = nơi lưu chung.
                .column(schema::text_null("storage_sealed"))
                .column(schema::string_len("schema_state", 16))
                .column(schema::timestamp_with_time_zone_null("schema_checked_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(index(
            "kernel_placements_name_unique",
            "kernel_placements",
            &["name"],
            true,
        ));

        plan.create_table(
            Table::new("kernel_tenants")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("slug", 63))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("status", 16))
                // Khách cha (bước 38); không foreign key.
                .column(schema::uuid_null("parent_id"))
                .column(schema::uuid("placement_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(index("kernel_tenants_slug_unique", "kernel_tenants", &["slug"], true));
        plan.create_index(index(
            "kernel_tenants_parent_idx",
            "kernel_tenants",
            &["parent_id"],
            false,
        ));
        plan.create_index(index(
            "kernel_tenants_placement_idx",
            "kernel_tenants",
            &["placement_id"],
            false,
        ));

        plan.create_table(
            Table::new("kernel_tenant_domains")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Nút trong cây tổ chức (bước 34).
                .column(schema::uuid_null("org_id"))
                .column(schema::string_len("domain", 253))
                .column(schema::string_len("status", 16))
                .column(schema::string_len("verification_token", 64))
                .column(schema::timestamp_with_time_zone_null("verified_at"))
                .column(schema::timestamp_with_time_zone_null("last_checked_at"))
                .column(schema::string_len_null("check_error", 200))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một tên miền thuộc đúng một khách trên cả nền tảng.
        plan.create_index(index(
            "kernel_tenant_domains_domain_unique",
            "kernel_tenant_domains",
            &["domain"],
            true,
        ));
        plan.create_index(index(
            "kernel_tenant_domains_tenant_idx",
            "kernel_tenant_domains",
            &["tenant_id", "id"],
            false,
        ));
        plan.create_index(index(
            "kernel_tenant_domains_check_sweep_idx",
            "kernel_tenant_domains",
            &["status", "last_checked_at"],
            false,
        ));

        plan.data(SeedMain);
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["kernel_tenant_domains", "kernel_tenants", "kernel_placements"] {
            plan.drop_table(table);
        }
    }
}

// Gieo placement `main` và khách mặc định (ID cố định).
struct SeedMain;

#[async_trait::async_trait]
impl DataStep for SeedMain {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let now = Timestamp::now();
        let backend = match db.backend() {
            crate::config::DatabaseBackend::Postgres => "postgres",
            crate::config::DatabaseBackend::Sqlite => "sqlite",
        };
        db.sql(
            "INSERT INTO kernel_placements (id, name, kind, backend, schema_state, created_at, updated_at) \
             VALUES (:id, 'main', 'shared', :backend, 'ready', :now, :now)",
        )
        .bind("id", MAIN_PLACEMENT.as_uuid())
        .bind("backend", backend.to_owned())
        .bind("now", now)
        .execute()
        .await?;
        db.sql(
            "INSERT INTO kernel_tenants (id, slug, name, status, placement_id, created_at, updated_at) \
             VALUES (:id, 'default', 'Default', 'active', :placement, :now, :now)",
        )
        .bind("id", DEFAULT_TENANT.as_uuid())
        .bind("placement", MAIN_PLACEMENT.as_uuid())
        .bind("now", now)
        .execute()
        .await?;
        Ok(())
    }
}
