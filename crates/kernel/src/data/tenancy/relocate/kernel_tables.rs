//! Split / merge policy of the tenant-level tables of the internal `kernel` module, and the table pair the
//! kernel handles itself: the organization tree (`kernel_org_units` + `kernel_org_closure`): split → the branch
//! root node becomes the root of the new tenant (depth reduced; the ancestor-descendant table keeps only the pairs
//! inside the branch); merge → the root of the merged tenant becomes a child of the receiving node (depth
//! increased, pairs added with every ancestor of the receiving node).

use std::sync::Arc;

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::{
    RelocateTable, Relocation, RelocationContext, RelocationKind, RelocationWarning, TableReport,
};
use crate::error::Error;
use crate::tenancy::org_tree::{closure, unit};
use crate::transfer::{TenantTables, tenant_is};

/// The table of the tenants' settings.
const SETTINGS: &str = "kernel_tenant_settings";

/// The plan's warning about settings that do not travel: their names, never a value, so that the operator sets again at the
/// receiving tenant what it needs. On a merge, every setting of the merged tenant (it is deleted); on a split, only the partner
/// accounts (`<module>.connection.…`): without them the new tenant neither sends nor accepts what its records wait for. `None`:
/// nothing of that is set.
pub(super) async fn settings_left_out(
    tables: &TenantTables,
    context: &RelocationContext,
) -> Result<Option<RelocationWarning>, Error> {
    let split = context.kind() == RelocationKind::Split;
    let set = tables
        .values(
            context.source().fresh_connection(),
            SETTINGS,
            &["name".to_owned()],
            tenant_is(context.source_tenant()),
        )
        .await
        .map_err(|error| Error::internal(error.to_string()))?;
    let mut names: Vec<String> = set.into_iter().flatten().flatten().collect();
    names.sort_unstable();
    if split {
        names.retain(|name| name.split('.').nth(1) == Some("connection"));
        return Ok((!names.is_empty()).then(|| RelocationWarning {
            table: SETTINGS.to_owned(),
            code: "relocation_connections_left_out".to_owned(),
            message: format!(
                "The partner accounts of the tenant stay with it. Until the new tenant sets its own, it sends nothing through \
                 them and accepts no webhook about the records it received: {}.",
                names.join(", ")
            ),
        }));
    }
    Ok((!names.is_empty()).then(|| RelocationWarning {
        table: SETTINGS.to_owned(),
        code: "relocation_settings_left_out".to_owned(),
        message: format!(
            "The settings of the merged tenant do not travel and are deleted with it; the receiving tenant keeps its \
             own. Set again there what it needs: {}.",
            names.join(", ")
        ),
    }))
}

/// Policy of the tenant-level tables of `kernel`.
pub(crate) fn kernel_relocation() -> Relocation {
    Relocation::new()
        .custom("kernel_org_units", Arc::new(OrgTreeTables))
        .handled_by("kernel_org_closure", "kernel_org_units")
        .by_org(&["kernel_job_runs"])
        // Thông báo đã nhận từ nhà cung cấp: sau lượt tách, địa chỉ cũ được đưa tới cả hai khách, nên khách nào cũng phải nhớ.
        .copy_on_split(&["kernel_inbound_deliveries"])
        // Lượt xuất: không đi theo, và lượt của khách nguồn cũng bị xoá (file có thể chứa dòng nay thuộc khách kia).
        .custom("kernel_exports", Arc::new(crate::ops::exports::ExportTable))
        // Cài đặt (có secret của đối tác) là của từng khách: tách thì ở lại khách nguồn, khách mới tự kết nối đối tác của
        // mình; gộp thì không cài đặt nào sang, kể cả khi khách nhận chưa đặt — chưa đặt là đang theo mặc định, cũng là
        // cấu hình của khách nhận. Kế hoạch nêu tên chúng (`settings_left_out`).
        .ephemeral(&[SETTINGS])
        // Chia sẻ bản ghi trỏ tới người / role / nút / API key của khách nguồn. Tách: ở lại nguồn. Gộp: không sang (role
        // hai khách cùng có thì người giữ nó ở khách nhận sẽ thấy bản ghi). Bản ghi dời đi mất chia sẻ (đóng chứ không
        // mở), khách đích chia lại với chủ thể của mình; kế hoạch nêu số chia sẻ (`shares.rs`).
        .ephemeral(&[super::shares::SHARES])
        // Khoá của khách nguồn bọc theo id khách nguồn: ở lại cả khi tách lẫn khi gộp (chuỗi audit của nguồn vẫn kiểm
        // được); khách đích dùng khoá của chính nó.
        .ephemeral(&["kernel_tenant_keys", "kernel_data_keys"])
        .sealed_when(SETTINGS, "value", crate::tenancy::settings::PURPOSE, "name", "secret")
        .ephemeral(&[
            "kernel_user_flags",
            // Ghi đè feature flag là thử nghiệm của riêng khách: khách tách ra bắt đầu không có, khách gộp vào bỏ.
            "kernel_tenant_flags",
            // Lượt nhập hàng loạt là việc tạm của khách nguồn (file xoá khi lượt xong, lượt xoá sau hạn lưu): không đi
            // theo nhánh. Lượt đang chạy khi gộp: khách nguồn mất dòng lượt, job của nó thấy không còn lượt thì dừng —
            // dòng đã ghi (của module đích) đi theo chính sách của module; nhập lại phần còn thiếu ở khách nhận.
            "kernel_imports",
            "kernel_import_chunks",
            "kernel_import_errors",
            "kernel_approval_requests",
            // Dấu "đã chép" của lượt gộp đang chạy (`combine.rs`): xoá khi lượt xong.
            super::combine::MERGES,
            "kernel_connection_status",
            "kernel_request_log",
            "kernel_throttle",
            // Hộp thư giả chỉ có ở sandbox, mà sandbox không tách / gộp.
            "kernel_sandbox_messages",
            "kernel_sandbox_links",
        ])
        // Job của khách trên bảng ở lại (yêu cầu duyệt, lượt nhập, lượt xuất), của khách không tách / gộp (sandbox), hay của cả
        // database (không của khách nào).
        .ephemeral_jobs(&[
            crate::ops::approvals::CLEAN_APPROVALS,
            crate::ops::imports::CLEAN_IMPORTS,
            crate::ops::imports::RUN_IMPORT,
            crate::ops::exports::CLEAN_EXPORT_FILES,
            crate::ops::exports::RUN_EXPORT,
            crate::ops::exports::RUN_FILTERED_EXPORT,
            crate::tenancy::sandbox::SANDBOX_COPY,
            crate::tenancy::dormant_seeds::SEED_TENANT,
            crate::backup::scheduled::BACKUP_JOB,
            crate::tenancy::moves::MOVE_TENANT,
            crate::tenancy::exports::EXPORT_TENANT,
            crate::tenancy::migration_runs::MIGRATE_PLACEMENTS,
            super::RELOCATE,
            // Job theo lịch của cả database. Kernel chỉ khai lịch khi cần (nhiều khách, có nơi lưu file) còn handler vẫn đăng
            // ký ở chế độ một khách, nên khai ở đây: không thì `relocation_violations` coi là loại chưa khai.
            crate::tenancy::domains::VERIFY_DOMAINS,
            crate::tenancy::exports::CLEAN_EXPORTS,
            crate::tenancy::dormant_seeds::SEED_DORMANT,
            crate::tenancy::sandbox::EXPIRE_SANDBOXES,
            crate::entitlement::provider::USAGE_UPKEEP,
        ])
}

/// The kernel's organization tree.
struct OrgTreeTables;

impl OrgTreeTables {
    /// The node rows of the source tenant that will go.
    async fn units(&self, context: &RelocationContext) -> Result<Vec<unit::Model>, Error> {
        let mut select = unit::Entity::find();
        select = match context.kind() {
            RelocationKind::Merge => {
                select.filter(unit::Column::TenantId.eq(context.source_tenant().as_uuid()))
            }
            RelocationKind::Split => select.filter(context.branch_condition("id")),
        };
        Ok(select.all(context.source().write()).await?)
    }
}

#[async_trait::async_trait]
impl RelocateTable for OrgTreeTables {
    async fn plan(&self, context: &RelocationContext) -> Result<TableReport, Error> {
        Ok(TableReport::rows(self.units(context).await?.len() as u64))
    }

    async fn copy_into(&self, context: &RelocationContext) -> Result<u64, Error> {
        // Cây tổ chức của một khách nhỏ (vài nghìn nút): một transaction cho cả cây, nút và cặp tổ tiên luôn khớp nhau.
        // Chạy lại vô hại: dòng đã có thì bỏ qua.
        let handle = context.begin_target().await?;
        let written = self.write(context, &handle.transaction).await?;
        handle.commit().await?;
        Ok(written)
    }

    async fn clean_from(&self, context: &RelocationContext) -> Result<u64, Error> {
        // Cây nhỏ: một transaction, nút và cặp tổ tiên luôn khớp nhau.
        let source = context.begin_source().await?;
        let deleted = clean(context, &source.transaction).await?;
        source.commit().await?;
        Ok(deleted)
    }
}

impl OrgTreeTables {
    /// Writes the tree's part to the target through `target` (one transaction); returns the node rows written.
    async fn write(
        &self,
        context: &RelocationContext,
        target: &sea_orm::DatabaseTransaction,
    ) -> Result<u64, Error> {
        let to = context.target_tenant().as_uuid();
        let units = self.units(context).await?;
        let mut closures = closure::Entity::find()
            .filter(closure::Column::TenantId.eq(context.source_tenant().as_uuid()))
            .all(context.source().write())
            .await?;
        let (units, rows) = match context.kind() {
            RelocationKind::Split => {
                let root = context.org().as_uuid();
                let base = units.iter().find(|row| row.id == root).map_or(0, |row| row.depth);
                let inside: std::collections::HashSet<Uuid> =
                    units.iter().map(|row| row.id).collect();
                closures.retain(|row| {
                    inside.contains(&row.ancestor_id) && inside.contains(&row.descendant_id)
                });
                let units: Vec<unit::Model> = units
                    .into_iter()
                    .map(|row| unit::Model {
                        tenant_id: to,
                        parent_id: if row.id == root { None } else { row.parent_id },
                        depth: row.depth - base,
                        ..row
                    })
                    .collect();
                (units, closures)
            }
            RelocationKind::Merge => {
                // Gốc của khách bị gộp (ID = ID khách) thành con của nút nhận `org`.
                let root = context.source_tenant().as_uuid();
                let under = context.org().as_uuid();
                let parent =
                    unit::Entity::find_by_id((to, under)).one(target).await?.ok_or_else(|| {
                        Error::internal(format!("unit {under} is gone from the target"))
                    })?;
                let above = closure::Entity::find()
                    .filter(closure::Column::TenantId.eq(to))
                    .filter(closure::Column::DescendantId.eq(under))
                    .all(target)
                    .await?;
                let units: Vec<unit::Model> = units
                    .into_iter()
                    .map(|row| unit::Model {
                        tenant_id: to,
                        parent_id: if row.id == root { Some(under) } else { row.parent_id },
                        depth: row.depth + parent.depth + 1,
                        ..row
                    })
                    .collect();
                let below: Vec<(Uuid, i32)> = closures
                    .iter()
                    .filter(|row| row.ancestor_id == root)
                    .map(|row| (row.descendant_id, row.depth))
                    .collect();
                for ancestor in &above {
                    for (descendant, depth) in &below {
                        closures.push(closure::Model {
                            tenant_id: to,
                            ancestor_id: ancestor.ancestor_id,
                            descendant_id: *descendant,
                            depth: ancestor.depth + 1 + depth,
                        });
                    }
                }
                (units, closures)
            }
        };
        let written = units.len() as u64;
        for chunk in units.chunks(100) {
            let models = chunk.iter().cloned().map(Into::<unit::ActiveModel>::into);
            unit::Entity::insert_many(models)
                .on_conflict_do_nothing()
                .exec_without_returning(target)
                .await?;
        }
        for chunk in rows.chunks(100) {
            let models = chunk
                .iter()
                .map(|row| closure::Model { tenant_id: to, ..*row })
                .map(Into::<closure::ActiveModel>::into);
            closure::Entity::insert_many(models)
                .on_conflict_do_nothing()
                .exec_without_returning(target)
                .await?;
        }
        Ok(written)
    }
}

/// Deletes at the source, through `source`, the tree's part that has moved; returns the rows deleted.
async fn clean(
    context: &RelocationContext,
    source: &sea_orm::DatabaseTransaction,
) -> Result<u64, Error> {
    let from = context.source_tenant().as_uuid();
    let ids: Vec<Uuid> = match context.kind() {
        RelocationKind::Merge => Vec::new(),
        RelocationKind::Split => closure::Entity::find()
            .filter(closure::Column::TenantId.eq(from))
            .filter(closure::Column::AncestorId.eq(context.org().as_uuid()))
            .all(source)
            .await?
            .into_iter()
            .map(|row| row.descendant_id)
            .collect(),
    };
    let mut deleted = 0;
    if context.kind() == RelocationKind::Merge {
        deleted += closure::Entity::delete_many()
            .filter(closure::Column::TenantId.eq(from))
            .exec(source)
            .await?
            .rows_affected;
        deleted += unit::Entity::delete_many()
            .filter(unit::Column::TenantId.eq(from))
            .exec(source)
            .await?
            .rows_affected;
        return Ok(deleted);
    }
    for chunk in ids.chunks(500) {
        deleted += closure::Entity::delete_many()
            .filter(closure::Column::TenantId.eq(from))
            .filter(closure::Column::DescendantId.is_in(chunk.iter().copied()))
            .exec(source)
            .await?
            .rows_affected;
        deleted += unit::Entity::delete_many()
            .filter(unit::Column::TenantId.eq(from))
            .filter(unit::Column::Id.is_in(chunk.iter().copied()))
            .exec(source)
            .await?
            .rows_affected;
    }
    Ok(deleted)
}
