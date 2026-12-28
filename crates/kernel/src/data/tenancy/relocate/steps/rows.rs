//! The part of the copy step the kernel does itself: every table it copies, in ONE transaction at the target.

use super::*;
use crate::tenancy::moves::extend_claim;
use crate::transfer::same_database;

impl TenantRelocations {
    /// Copies the rows of `resolved` that go, and asks the modules to fold the rows both tenants have. The inner error
    /// is a refusal: everything is rolled back, and the caller ends the run so that the tenants serve again.
    pub(super) async fn copy_rows(
        &self,
        (row, runner): (&Model, &str),
        tables: &TenantTables,
        resolved: &[Resolved],
        context: &RelocationContext,
        sealer: &Sealer,
    ) -> Result<Result<Vec<CopiedTable>, Error>, Error> {
        let run = row.id;
        let policies = self.setup.policies()?;
        // Hỏi trước khi mở transaction: câu hỏi đi qua kết nối ghi, SQLite chỉ có một.
        let at_control = same_database(self.control(), context.target()).await.map_err(transfer)?;
        let merge = context.kind() == RelocationKind::Merge;
        let target_tenant = context.target_tenant();
        // Một transaction ở đích cho mọi bảng kernel tự chép (chạy lại thì: tách — xoá rồi chép lại; gộp — đã commit thì
        // có dấu, không vào đây); các bước của kernel dùng transaction bên trong handle.
        let target = RelocationContext::begin_on(context.target()).await?;
        let transaction = &target.transaction;
        if !merge {
            // Lần chép trước bị ngắt sau khi commit: đích có dòng của khách mới — chép lại từ đầu.
            // Trừ khoá của khách đích: lần chép trước của bảng `Custom` đã tạo chúng (khoá chuỗi audit…), và khoá không bao
            // giờ bị xoá ngầm.
            let keep = crate::security::keys::schema::KEY_TABLES;
            tables
                .delete(transaction, target_tenant, |table| !keep.contains(&table))
                .await
                .map_err(transfer)?;
        }
        let mut copied = Vec::new();
        let mut refused = None;
        for table in resolved {
            let Treatment::Select { condition, .. } = &table.treatment else { continue };
            let sealed = policies.sealed(&table.table);
            let rewrite = |row: &mut Row| rewrite(row, context, table, &sealed, sealer);
            let mut rows = 0;
            for part in parents_first(tables, &table.table, condition, context.source()).await? {
                rows += tables
                    .copy_where(context.source(), transaction, &table.table, part, &rewrite, merge)
                    .await
                    .map_err(transfer)?;
            }
            if merge {
                // `ON CONFLICT DO NOTHING` bỏ im lặng dòng mà khách khác giữ khoá chính / giá trị unique ở database đích:
                // lần kiểm trước khi chép bắt phần lớn, đây bắt dòng khách thứ ba ghi chen sau lần kiểm đó. Kiểm ngay
                // trong transaction, trước khi chép bảng con: thiếu dòng thì rollback (đích không đổi, không có dòng con
                // trỏ nhầm sang dòng của khách khác) và lượt `failed`. Dòng đã chép nằm trong transaction này giữ khoá
                // của nó: khách khác không chen được sau lần kiểm.
                let (wanted, present) =
                    arrived(tables, context, table, condition, transaction).await?;
                if present < wanted {
                    refused = Some((table.table.clone(), wanted - present));
                    break;
                }
            }
            copied.push(CopiedTable::new(table.table.clone(), rows));
        }
        if let Some((table, rows)) = refused {
            target.rollback().await?;
            // File đã chép ở đích (bước chép file chạy trước) thành file thừa của khách nhận: không ai trỏ tới.
            return Ok(Err(errors::rows_refused(&table, rows)));
        }
        // Bảng một dòng mỗi khách mà hai bên cùng có: module gộp dòng của khách bị gộp vào dòng của khách nhận, sau khi mọi
        // dòng khác đã sang, cùng transaction (`combine.rs`).
        let (target, combined) =
            super::super::combine::combine_rows(tables, resolved, context, target).await?;
        match combined {
            Ok(rows) => copied.extend(rows),
            Err(refusal) => {
                target.rollback().await?;
                return Ok(Err(refusal));
            }
        }
        // Việc hẹn giờ đi cùng bản ghi của nó, cùng transaction: có bản ghi thì có việc.
        let waiting = policies.waiting_jobs(tables, resolved, context, false).await?;
        copied.extend(
            super::super::jobs::copy(tables, &waiting, context, &target.transaction).await?,
        );
        let target = if merge {
            let (target, completed) = policies.complete_merge(context, target).await?;
            // Module nuốt một lỗi của database: ở Postgres transaction đã hỏng, lần commit thành rollback không báo.
            let alive = Query::select().expr(Expr::val(1)).to_owned();
            let completed = match completed {
                Ok(()) => sea_orm::ConnectionTrait::query_one(&target.transaction, &alive)
                    .await
                    .map(|_| ())
                    .map_err(Error::from),
                refused => refused,
            };
            if let Err(refusal) = completed {
                target.rollback().await?;
                return Ok(Err(refusal));
            }
            target
        } else {
            target
        };
        if merge {
            super::super::shares::end_unit_shares(&target, context).await?;
            super::super::combine::mark(&target, context, run, &copied).await?;
        }
        // Tách: module ghi thêm thứ dòng của nhánh không mang theo (lệnh cấm giữ ở nút trên), cùng transaction. Module từ chối
        // thì lượt kết thúc (`or_end`); lỗi khác thì dừng ở `frozen`, chạy lại được.
        let target = if merge { target } else { policies.complete_split(context, target).await? };
        let transaction = &target.transaction;
        // Dòng thay đổi chép sang giữ ID cũ hơn con trỏ của thiết bị (và bản ghi lâu không sửa không còn dòng nào): mốc
        // "đồng bộ lại từ đầu" cho khách nhận ở MỌI bảng đồng bộ, bảng đi theo cách nào cũng vậy (`sync::relocation`),
        // cùng transaction với dòng chép, khi khách nhận còn đứng yên.
        for table in resolved.iter().filter(|table| policies.is_sync_table(&table.table)) {
            sync::mark_reset(transaction, &table.table, target_tenant, run).await?;
        }
        // Chép lâu hơn hạn lease mà bên khác đã nhận hay huỷ lượt: không commit dòng nào nữa.
        if at_control {
            // Đích là chính database điều khiển: ghi trong transaction này (SQLite chỉ có một kết nối ghi, transaction đang
            // giữ nó). Gia hạn luôn phần giữ job của lượt, để không worker nào nhận nó ngay khi khoá ghi được nhả.
            self.hold_lease_in(transaction, row, runner).await?;
            extend_claim(transaction, runner).await?;
        } else {
            self.hold_lease(row, runner).await?;
        }
        target.commit().await?;
        Ok(Ok(copied))
    }
}

/// The rows of `table` that go, split into parts to copy one after the other: a table with a foreign key to itself (a
/// tree) one level at a time, because a row is refused before the row it points to is there.
async fn parents_first(
    tables: &TenantTables,
    table: &str,
    condition: &Condition,
    source: &crate::database::Database,
) -> Result<Vec<Condition>, Error> {
    use std::collections::{HashMap, HashSet};
    let connection = source.fresh_connection();
    let keys = crate::transfer::foreign_keys(connection, table).await.map_err(transfer)?;
    // Bảng có thể trỏ tới chính nó bằng nhiều cột (cha, bản được thay): dòng đợi mọi dòng nó trỏ tới.
    let mut columns = vec!["id".to_owned()];
    let own = keys.into_iter().filter(|key| key.parent == table && key.parent_column == "id");
    columns.extend(own.map(|key| key.column));
    if columns.len() == 1 || !tables.is_uuid_column(table, "id") {
        return Ok(vec![condition.clone()]);
    }
    let rows =
        tables.values(connection, table, &columns, condition.clone()).await.map_err(transfer)?;
    let mut waiting: HashMap<Uuid, Vec<Uuid>> = rows
        .into_iter()
        .filter_map(|row| {
            let mut ids = row.into_iter().map(|id| id.as_deref()?.parse().ok());
            Some((ids.next()??, ids.flatten().collect()))
        })
        .collect();
    let backend = sea_orm::ConnectionTrait::get_database_backend(connection);
    let mut parts = Vec::new();
    while !waiting.is_empty() {
        // Dòng mà dòng trên nó không còn chờ: đã ở phần trước, không đi, hay không có. Vòng (dữ liệu hỏng): chép cả phần
        // còn lại một lần, database tự quyết.
        let mut level: HashSet<Uuid> = waiting
            .iter()
            .filter(|(id, above)| {
                above.iter().all(|above| above == *id || !waiting.contains_key(above))
            })
            .map(|(id, _)| *id)
            .collect();
        if level.is_empty() {
            level = waiting.keys().copied().collect();
        }
        waiting.retain(|id, _| !level.contains(id));
        let ids: Vec<Uuid> = level.into_iter().collect();
        parts.push(
            Condition::all().add(condition.clone()).add(crate::db::uuids_in(backend, "id", &ids)),
        );
    }
    // Không dòng nào: một phần rỗng, để số dòng vẫn được báo.
    if parts.is_empty() {
        parts.push(condition.clone());
    }
    Ok(parts)
}
