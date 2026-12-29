//! Version 0.9 could move a tenant to another placement, split a branch off a tenant and merge one tenant into another.
//! [`DropRelocation`] removes the tables of those runs. The upgrade stops, changing nothing, while a run is unfinished
//! or has left something only 0.9 can clean up; what finished runs still mean for the data stays in two places:
//!
//! - `kernel_tenants.data_shared_until`: until when the tenant's data was in one place with another tenant's (the end
//!   of its last split or merge). A person's account may have existed on both sides until then.
//! - A tenant merged into another one becomes `abandoned`: its data is with the tenant that received it, and all that
//!   is left to do with it is to delete it for good.

use uuid::Uuid;

use super::control;
use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{Alter, DataStep, Migration, Plan, Table, schema};

pub(crate) struct DropRelocation;

impl Migration for DropRelocation {
    fn name(&self) -> &'static str {
        "m0014_drop_relocation"
    }

    fn up(&self, plan: &mut Plan) {
        // Migration này phải đứng ngay sau migration cuối của 0.9 (`kernel` chạy đầu tiên): dừng ở đây thì database chưa có migration
        // nào của bản mới, nên bản 0.9 vẫn mở được nó để làm nốt.
        plan.data(RefuseUnfinished);
        plan.alter_table(
            Alter::table("kernel_tenants")
                .add_column(schema::timestamp_with_time_zone_null("data_shared_until")),
        );
        plan.data(KeepWhatFinishedRunsMean);
        // migration-safety: bản 0.9 chạy cạnh không được mở lượt mới sau lần kiểm ở trên.
        plan.drop_table("kernel_relocation_merges");
        // migration-safety: như trên.
        plan.drop_table("kernel_relocations");
        // migration-safety: như trên.
        plan.drop_table("kernel_tenant_moves");
    }

    fn down(&self, plan: &mut Plan) {
        // Các bảng trở lại trống: bản 0.9 chạy được, chỉ không còn sổ các lượt cũ. Khách đã gộp ở lại `abandoned`, trạng thái
        // bản 0.9 cũng có và cũng chỉ cho xoá hẳn.
        control::moves(plan);
        control::relocations(plan);
        merges(plan);
        plan.alter_table(Alter::table("kernel_tenants").drop_column("data_shared_until"));
    }
}

/// `kernel_relocation_merges` (`m0009_relocation_merges`).
pub(super) fn merges(plan: &mut Plan) {
    plan.create_table(
        Table::new("kernel_relocation_merges")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("relocation_id"))
            .column(schema::text("tables"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "relocation_id"]),
    );
}

/// Stops the upgrade while a run of 0.9 needs 0.9: the message names each run and the command that ends it.
struct RefuseUnfinished;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[async_trait::async_trait]
impl DataStep for RefuseUnfinished {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut todo = Vec::new();
        // Placement đích có thể đã bị gỡ khỏi sổ: LEFT JOIN, nêu ID thay tên.
        let moves = db
            .sql(
                "SELECT t.slug, p.name, m.to_placement_id, m.state FROM kernel_tenant_moves m \
                 JOIN kernel_tenants t ON t.id = m.tenant_id \
                 LEFT JOIN kernel_placements p ON p.id = m.to_placement_id \
                 WHERE m.state NOT IN ('done', 'aborted') ORDER BY m.id",
            )
            .all::<(String, Option<String>, Uuid, String)>()
            .await?;
        for (tenant, placement, id, state) in moves {
            let to = placement.unwrap_or_else(|| id.to_string());
            // Đã chuyển sang đích rồi thì `--abort` không còn được, chỉ làm nốt.
            let abort = if state == "switched" {
                String::new()
            } else {
                format!(" (or give it up: `tenant move {tenant} --abort`)")
            };
            todo.push(format!(
                "the move of tenant `{tenant}` is unfinished: `tenant move {tenant} --to {to}`{abort}"
            ));
        }
        let runs = db
            .sql(
                "SELECT id, kind FROM kernel_relocations \
                 WHERE state NOT IN ('requested', 'done', 'failed') ORDER BY id",
            )
            .all::<(Uuid, String)>()
            .await?;
        for (id, kind) in runs {
            todo.push(format!("a {kind} is unfinished: `tenant {kind} --resume {id}`"));
        }
        // Bản sao còn nằm ở placement khách không dùng: sau khi bỏ sổ này không còn gì biết tới nó, kể cả lần xoá hẳn khách.
        let copies = db
            .sql(
                "SELECT DISTINCT t.slug, p.name FROM kernel_tenant_moves m \
                 JOIN kernel_tenants t ON t.id = m.tenant_id \
                 JOIN kernel_placements p ON p.id = \
                   CASE WHEN m.state = 'done' THEN m.from_placement_id ELSE m.to_placement_id END \
                 WHERE ((m.state = 'done' AND m.keep_source = :kept) \
                        OR (m.state = 'aborted' AND m.error IS NOT NULL)) \
                   AND t.status <> 'deleted' AND p.id <> t.placement_id \
                 ORDER BY t.slug, p.name",
            )
            .bind("kept", true)
            .all::<(String, String)>()
            .await?;
        for (tenant, placement) in copies {
            todo.push(format!(
                "a copy of tenant `{tenant}` is left on placement `{placement}`: \
                 `tenant purge-copy {tenant} --placement {placement}` (if the database of that placement no longer \
                 exists, see \"naming moves, splits or merges\" in docs/RUNBOOK.md)"
            ));
        }
        let left = db
            .sql(
                "SELECT t.slug FROM kernel_tenants t WHERE t.status = 'provisioning' AND EXISTS ( \
                   SELECT 1 FROM kernel_relocations r \
                   WHERE r.kind = 'split' AND r.state = 'failed' AND r.target_tenant_id = t.id) \
                 ORDER BY t.slug",
            )
            .all::<(String,)>()
            .await?;
        for (tenant,) in left {
            todo.push(format!(
                "tenant `{tenant}` was left half-made by a split that failed: delete it for good \
                 (`POST /api/v1/kernel/tenants/{tenant}/erase`)"
            ));
        }
        // Không lượt nào giữ mà khách vẫn ở trạng thái của một lượt: bản mới không có trạng thái đó.
        if todo.is_empty() {
            let stuck = db
                .sql(
                    "SELECT slug, status FROM kernel_tenants \
                     WHERE status IN ('moving', 'maintenance') ORDER BY slug",
                )
                .all::<(String, String)>()
                .await?;
            for (tenant, status) in stuck {
                todo.push(format!(
                    "tenant `{tenant}` is still `{status}` although no move, split or merge holds it: \
                     find out why and make it `active` again"
                ));
            }
        }
        if todo.is_empty() {
            return Ok(());
        }
        Err(Error::internal(format!(
            "this version no longer moves, splits or merges tenants, and only version 0.9 can finish what is \
             left. Nothing was changed: go back to version 0.9, do the following there, then upgrade again. {}",
            todo.join("; ")
        )))
    }
}

/// Before the tables go: `data_shared_until`, merged tenants, and the queued work of the removed feature.
struct KeepWhatFinishedRunsMean;

#[async_trait::async_trait]
impl DataStep for KeepWhatFinishedRunsMean {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        db.sql(
            "UPDATE kernel_tenants SET data_shared_until = ( \
               SELECT MAX(COALESCE(r.finished_at, r.updated_at)) FROM kernel_relocations r \
               WHERE r.state = 'done' \
                 AND (r.source_tenant_id = kernel_tenants.id OR r.target_tenant_id = kernel_tenants.id))",
        )
        .execute()
        .await?;
        db.sql("UPDATE kernel_tenants SET status = 'abandoned' WHERE status = 'merged'")
            .execute()
            .await?;
        // Job của lượt đã xong (hay yêu cầu chưa chạy): không còn handler nào nhận.
        // tenant-scope: nâng cấp dữ liệu, bỏ job của tính năng đã gỡ cho mọi khách.
        db.sql("DELETE FROM kernel_jobs WHERE kind IN ('kernel.move_tenant', 'kernel.relocate')")
            .execute()
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
