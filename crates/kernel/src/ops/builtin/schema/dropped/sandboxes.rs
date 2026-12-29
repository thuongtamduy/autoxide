//! Sandboxes (test copies of a tenant): a sandbox held back mail and webhooks, which this version no longer does, so the
//! upgrade stops while one exists instead of turning it into a tenant that sends for real.

use uuid::Uuid;

use super::super::tenant;
use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{Alter, DataStep, Index, Plan, schema};

pub(super) fn up(plan: &mut Plan) {
    plan.data(ForgetSandboxes);
    plan.drop_table("kernel_sandbox_messages");
    plan.drop_table("kernel_sandbox_links");
    // Index trước cột: SQLite không bỏ được cột còn nằm trong index.
    plan.drop_index("kernel_tenants_sandbox_expiry_idx", "kernel_tenants");
    plan.drop_index("kernel_tenants_sandbox_of_idx", "kernel_tenants");
    for column in ["kind", "sandbox_of", "sandbox_expires_at", "sandbox_options"] {
        plan.alter_table(Alter::table("kernel_tenants").drop_column(column));
    }
}

pub(super) fn down(plan: &mut Plan) {
    for column in [
        schema::string_len("kind", 16).default("production"),
        schema::uuid_null("sandbox_of"),
        schema::timestamp_with_time_zone_null("sandbox_expires_at"),
        schema::text_null("sandbox_options"),
    ] {
        plan.alter_table(Alter::table("kernel_tenants").add_column(column));
    }
    plan.create_index(
        Index::new("kernel_tenants_sandbox_expiry_idx")
            .on("kernel_tenants", ["kind", "sandbox_expires_at"]),
    );
    plan.create_index(
        Index::new("kernel_tenants_sandbox_of_idx").on("kernel_tenants", ["sandbox_of"]),
    );
    tenant::sandboxes(plan);
}

/// Sandboxes not deleted for good.
pub(super) async fn left(db: &MigrationDb<'_>, todo: &mut Vec<String>) -> Result<(), Error> {
    let sandboxes = db
        .sql(
            "SELECT s.id, s.slug, o.slug FROM kernel_tenants s \
             LEFT JOIN kernel_tenants o ON o.id = s.sandbox_of \
             WHERE s.kind = 'sandbox' AND s.status <> 'deleted' ORDER BY s.slug",
        )
        .all::<(Uuid, String, Option<String>)>()
        .await?;
    for (id, sandbox, origin) in sandboxes {
        let origin = origin.map(|slug| format!(" of tenant `{slug}`")).unwrap_or_default();
        todo.push(format!(
            "sandbox `{sandbox}`{origin} still exists: delete it (`DELETE /api/v1/kernel/sandboxes/{id}`, called in \
             that tenant by its people or, when nobody there can sign in, by platform staff with support access)"
        ));
    }
    Ok(())
}

/// Queued work and settings of the removed feature: nothing reads them any more.
struct ForgetSandboxes;

#[async_trait::async_trait]
impl DataStep for ForgetSandboxes {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: nâng cấp dữ liệu, bỏ job của tính năng đã gỡ cho mọi khách.
        db.sql("DELETE FROM kernel_jobs WHERE kind IN ('kernel.sandbox_copy', 'kernel.expire_sandboxes')")
            .execute()
            .await?;
        // tenant-scope: như trên, với cài đặt chỉ dùng trong sandbox.
        db.sql("DELETE FROM kernel_tenant_settings WHERE name = 'kernel.sandbox.webhook_urls'")
            .execute()
            .await?;
        Ok(())
    }
}
