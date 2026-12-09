//! The kernel module's one migration: every table of the kernel in its current shape, the placement `main` (the
//! control database) and the default tenant.
//!
//! Tables live next to each other by plane: [`control`] (describe the tenants and their databases, data only in the
//! control database) and [`tenant`] (tenant level, on every database of data). The helper tables (`kernel_events`,
//! `kernel_jobs`, `kernel_throttle`) come from the same functions modules use.

mod control;
mod tenant;

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{DataStep, HelperTable, Migration, Plan};
use crate::tenancy::{DEFAULT_TENANT, MAIN_PLACEMENT};
use crate::time::Timestamp;

use super::NAME;

/// Helper tables of the kernel module itself: `kernel.setting_changed` and the other kernel events, the kernel's jobs
/// (`kernel.verify_domains`…).
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct CreateKernel;

impl Migration for CreateKernel {
    fn name(&self) -> &'static str {
        "m0001_create_kernel"
    }

    fn up(&self, plan: &mut Plan) {
        control::create(plan);
        plan.data(SeedMain);
        tenant::create(plan);
        crate::migration::helper_tables(plan, NAME, HELPERS);
        // Bảng đếm rate limit theo API key dùng chung mọi máy chủ.
        crate::throttle::create_table(plan, NAME);
        // Chỉ mục "chứa" của tìm kiếm mặc định: FTS5 trigram (SQLite), `pg_trgm` (Postgres).
        crate::search::database::create_text_index(plan);
    }

    fn down(&self, plan: &mut Plan) {
        // Kiểm trước, bỏ bảng sau, cùng transaction của migration: còn khoá của khách thì không bảng nào bị bỏ.
        plan.data(crate::security::keys::schema::RefuseKeyLoss);
        crate::search::database::drop_text_index(plan);
        crate::throttle::drop_table(plan, NAME);
        crate::migration::drop_helper_tables(plan, NAME, HELPERS);
        tenant::drop(plan);
        control::drop(plan);
    }
}

/// Seeds the placement `main` and the default tenant (fixed IDs).
struct SeedMain;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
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
