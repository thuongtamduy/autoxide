//! Placements (a tenant in a database of its own): every tenant now lives in the installation's one database, so the
//! upgrade stops while a tenant is anywhere else instead of losing sight of its data.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use super::super::{MAIN_PLACEMENT, seed_main_placement};
use super::control;
use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{Alter, DataStep, Index, Plan, Rebuild, schema};

pub(super) fn up(plan: &mut Plan) {
    plan.data(ForgetPlacements);
    // Index trước cột: SQLite không bỏ được cột còn nằm trong index.
    plan.drop_index("kernel_tenants_placement_idx", "kernel_tenants");
    plan.alter_table(Alter::table("kernel_tenants").drop_column("placement_id"));
    plan.drop_table("kernel_migration_runs");
    plan.drop_table("kernel_placements");
}

/// Runs after the other parts, which give `kernel_tenants` back the rest of its 0.9 columns: the table is rebuilt in its
/// whole 0.9 shape, because SQLite cannot add a `NOT NULL` column without a default.
pub(super) fn down(plan: &mut Plan) {
    control::placements(plan);
    control::migration_runs(plan);
    plan.alter_table(Alter::table("kernel_tenants").add_column(schema::uuid_null("placement_id")));
    plan.data(EveryTenantOnMain);
    let tenants = control::tenants()
        .column(schema::uuid_null("lease_holder"))
        .column(schema::big_integer_null("lease_until"))
        .column(schema::text("path").default(""));
    plan.rebuild_table(Rebuild::to(tenants));
    plan.create_index(
        Index::new("kernel_tenants_placement_idx").on("kernel_tenants", ["placement_id"]),
    );
}

/// Tenants whose data is not in this database, and events recorded for them that did not arrive yet.
pub(super) async fn elsewhere(db: &MigrationDb<'_>, todo: &mut Vec<String>) -> Result<(), Error> {
    let tenants = db
        .sql(
            "SELECT t.id, t.slug, t.status, t.placement_id, p.name FROM kernel_tenants t \
             LEFT JOIN kernel_placements p ON p.id = t.placement_id \
             WHERE t.placement_id <> :main AND t.status <> 'deleted' ORDER BY t.slug",
        )
        .bind("main", MAIN_PLACEMENT)
        .all::<(Uuid, String, String, Uuid, Option<String>)>()
        .await?;
    let related = relatives(db).await?;
    for (id, tenant, status, placement, name) in tenants {
        let place = name.unwrap_or_else(|| placement.to_string());
        let to_main = format!("`tenant move {tenant} --to main`");
        let erase = format!("`POST /api/v1/kernel/tenants/{id}/erase`");
        // Bản 0.9 chỉ dời khách đang hoạt động.
        let way = match status.as_str() {
            "suspended" => format!(
                "make it active again, {to_main}, then suspend it again; or delete it for good ({erase})"
            ),
            "provisioning" | "abandoned" | "merged" => format!("delete it for good ({erase})"),
            _ => to_main,
        };
        // Tách giữ nguyên ID của dòng chép (role…): hai khách của một lượt tách không nằm chung một database được, nên lệnh
        // dời về `main` của bản 0.9 hỏng vì trùng khoá.
        let relatives =
            related.get(&id).filter(|_| matches!(status.as_str(), "active" | "suspended"));
        let way = match relatives {
            Some(relatives) => format!(
                "a split made it share ids with {relatives}, so 0.9 cannot move it into the same database: merge one into \
                 the other (`tenant merge {tenant} --into <tenant> --under-org <unit> --reason <text>`, both active) and then delete the \
                 merged one for good ({erase}), delete it without merging if its data is no longer needed, or stay on 0.9"
            ),
            None => way,
        };
        todo.push(format!("tenant `{tenant}` is in the database of placement `{place}`: {way}"));
    }
    // Event của khách ở database khác, bản 0.9 ghi nợ thành job: bản này ghi thẳng, không còn ai chạy job đó.
    // tenant-scope: kiểm trước khi nâng cấp, job của mọi khách.
    let owed = db
        .sql(
            "SELECT id FROM kernel_jobs WHERE kind = 'kernel.record_tenant_event' \
             AND completed_at IS NULL AND failed_at IS NULL",
        )
        .all::<(Uuid,)>()
        .await?
        .len();
    if owed > 0 {
        todo.push(format!(
            "{owed} event(s) about tenants wait in the job queue (`kernel.record_tenant_event`): let the server run until \
             they are done"
        ));
    }
    Ok(())
}

/// For each tenant with data that finished splits, and merges after them, tie to other tenants with data (directly or
/// through a third one): their slugs, for the message.
//
// Gộp cũng nối: dòng sang khách nhận với nguyên ID. Hai khách vốn độc lập gộp với nhau không bị nêu nhầm: khách đã gộp
// không còn dữ liệu nên không có trong kết quả.
async fn relatives(db: &MigrationDb<'_>) -> Result<BTreeMap<Uuid, String>, Error> {
    let runs = db
        .sql(
            "SELECT source_tenant_id, target_tenant_id FROM kernel_relocations \
             WHERE state = 'done' AND target_tenant_id IS NOT NULL ORDER BY id",
        )
        .all::<(Uuid, Uuid)>()
        .await?;
    // Mỗi nhóm: các khách nối với nhau qua các lượt tách, gộp.
    let mut groups: Vec<BTreeSet<Uuid>> = Vec::new();
    for (source, target) in runs {
        let mut joined = BTreeSet::from([source, target]);
        groups.retain(|group| {
            let apart = group.is_disjoint(&joined);
            if !apart {
                joined.extend(group);
            }
            apart
        });
        groups.push(joined);
    }
    let living: BTreeMap<Uuid, String> = db
        .sql("SELECT id, slug FROM kernel_tenants WHERE status NOT IN ('deleted', 'merged')")
        .all::<(Uuid, String)>()
        .await?
        .into_iter()
        .collect();
    let mut related = BTreeMap::new();
    for group in &groups {
        for id in group.iter().filter(|id| living.contains_key(*id)) {
            let others: Vec<String> = group
                .iter()
                .filter(|other| *other != id)
                .filter_map(|other| living.get(other))
                .map(|slug| format!("`{slug}`"))
                .collect();
            if !others.is_empty() {
                related.insert(*id, others.join(", "));
            }
        }
    }
    Ok(related)
}

/// Queued work of the removed feature: nothing runs it any more.
struct ForgetPlacements;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[async_trait::async_trait]
impl DataStep for ForgetPlacements {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: nâng cấp dữ liệu, bỏ job của tính năng đã gỡ cho mọi khách.
        db.sql("DELETE FROM kernel_jobs WHERE kind = 'kernel.migrate_placements'")
            .execute()
            .await?;
        Ok(())
    }
}

/// Rolling back: the placement `main`, with every tenant on it.
struct EveryTenantOnMain;

#[async_trait::async_trait]
impl DataStep for EveryTenantOnMain {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        seed_main_placement(db).await?;
        db.sql("UPDATE kernel_tenants SET placement_id = :main")
            .bind("main", MAIN_PLACEMENT)
            .execute()
            .await?;
        Ok(())
    }
}
