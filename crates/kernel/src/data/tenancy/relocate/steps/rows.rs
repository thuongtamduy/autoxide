//! The part of the copy step the kernel does itself: every table it copies, in ONE transaction at the target.

use super::*;

impl TenantRelocations {
    /// Copies the rows of `resolved` that go, and asks the modules to fold the rows both tenants have. The inner error
    /// is a refusal: everything is rolled back, and the caller ends the run so that the tenants serve again.
    pub(super) async fn copy_rows(
        &self,
        run: Uuid,
        tables: &TenantTables,
        resolved: &[Resolved],
        context: &RelocationContext,
        sealer: &Sealer,
    ) -> Result<Result<Vec<CopiedTable>, Error>, Error> {
        let policies = self.setup.policies()?;
        let merge = context.kind() == RelocationKind::Merge;
        let target_tenant = context.target_tenant();
        // Một transaction ở đích cho mọi bảng kernel tự chép (chạy lại thì: tách — xoá rồi chép lại; gộp — bỏ dòng đã
        // có); các bước của kernel dùng transaction bên trong handle.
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
            let rows = tables
                .copy_where(
                    context.source(),
                    transaction,
                    &table.table,
                    condition.clone(),
                    &rewrite,
                    merge,
                )
                .await
                .map_err(transfer)?;
            if merge {
                // `ON CONFLICT DO NOTHING` bỏ im lặng dòng mà khách khác giữ khoá chính / giá trị unique ở database đích:
                // lần kiểm trước khi chép bắt phần lớn, đây bắt dòng khách thứ ba ghi chen sau lần kiểm đó. Kiểm ngay
                // trong transaction, trước khi chép bảng con: thiếu dòng thì rollback (đích không đổi, không có dòng con
                // trỏ nhầm sang dòng của khách khác) và lượt `failed`. Dòng đã chép nằm trong transaction này giữ khoá
                // của nó: khách khác không chen được sau lần kiểm.
                let (wanted, present) =
                    arrived(tables, context, &table.table, condition, transaction).await?;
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
            super::super::combine::combine_rows(run, tables, resolved, context, target).await?;
        match combined {
            Ok(rows) => copied.extend(rows),
            Err(refusal) => {
                target.rollback().await?;
                return Ok(Err(refusal));
            }
        }
        let transaction = &target.transaction;
        // Dòng thay đổi chép sang giữ ID cũ hơn con trỏ của thiết bị (và bản ghi lâu không sửa không còn dòng nào): mốc
        // "đồng bộ lại từ đầu" cho khách nhận ở MỌI bảng đồng bộ, bảng đi theo cách nào cũng vậy (`sync::relocation`),
        // cùng transaction với dòng chép, khi khách nhận còn đứng yên.
        for table in resolved.iter().filter(|table| policies.is_sync_table(&table.table)) {
            sync::mark_reset(transaction, &table.table, target_tenant, run).await?;
        }
        target.commit().await?;
        Ok(Ok(copied))
    }
}

/// What [`copy_rows`](TenantRelocations::copy_rows) reported when it committed, counted again at the source (which takes
/// no writes): a resumed run reports the same numbers.
pub(super) async fn already_copied(
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
) -> Result<Vec<CopiedTable>, Error> {
    let mut copied = Vec::new();
    for table in resolved {
        let Treatment::Select { condition, .. } = &table.treatment else { continue };
        let rows = tables
            .count_matching(context.source(), &table.table, condition.clone())
            .await
            .map_err(transfer)?;
        copied.push(CopiedTable::new(table.table.clone(), rows));
    }
    copied.extend(super::super::combine::combined_rows(tables, resolved, context).await?);
    Ok(copied)
}
