//! Imports and a person's own data: the runs they started are deleted with their account, and their export of personal
//! data lists the runs.
//
// Dòng module đã ghi từ file là dữ liệu của module, không phải của lượt nhập: module tự lo theo luật của nó. Ở đây chỉ có
// lượt, file còn giữ (lượt chưa xong) và lỗi từng dòng (câu lỗi có thể chép lại giá trị trong file).

use std::sync::Arc;

use serde_json::{Value, json};
use uuid::Uuid;

use super::rows::{ChunkRow, ErrorRow, ImportRunRow};
use crate::db::{Queries as _, TenantTx};
use crate::error::Error;
use crate::event::{Delivered, EventHandler};
use crate::privacy::{PeoplePage, PersonalData};
use crate::tenancy::TenantContext;

/// Runs deleted per transaction.
const BATCH: u64 = 500;

/// The kernel's part for one user, `inner` with that person's bulk imports: listed under `imports`; deleted with their
/// files and errors when the account is deleted (on redelivery there is nothing left to delete).
pub(crate) struct WithImports<T>(pub(crate) Arc<T>);

/// Deletes the runs `ids` with their errors and files, in `transaction`; the number of runs deleted.
//
// Dòng của lượt TRƯỚC, rồi mới tới lỗi và khối: mọi giao dịch của job và của lúc tải file lên đều cập nhật dòng lượt trước
// khi ghi lỗi hay khối, nên lô đang chạy hoặc commit xong rồi mới bị xoá cả, hoặc thấy lượt không còn và không ghi gì.
// Mọi chỗ xoá dùng chung thứ tự này, và khoá các lượt theo thứ tự `id`, để không khoá chéo nhau trên Postgres.
pub(super) async fn delete_runs(transaction: &TenantTx, ids: Vec<Uuid>) -> Result<u64, Error> {
    transaction
        .find::<ImportRunRow>()
        .filter(ImportRunRow::ID.is_in(ids.clone()))
        .order_asc(ImportRunRow::ID)
        .for_update()
        .all()
        .await?;
    let deleted = transaction
        .delete::<ImportRunRow>()
        .filter(ImportRunRow::ID.is_in(ids.clone()))
        .exec()
        .await?;
    transaction.delete::<ErrorRow>().filter(ErrorRow::IMPORT_ID.is_in(ids.clone())).exec().await?;
    transaction.delete::<ChunkRow>().filter(ChunkRow::IMPORT_ID.is_in(ids)).exec().await?;
    Ok(deleted)
}

#[async_trait::async_trait]
impl<T: EventHandler + 'static> EventHandler for WithImports<T> {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.handle(event).await?;
        let Some(user_id) = crate::privacy::deleted_user(event) else { return Ok(()) };
        let mut deleted = 0;
        loop {
            let transaction = event.tenant.db().begin_write().await?;
            let runs: Vec<(Uuid,)> = transaction
                .find::<ImportRunRow>()
                .filter(ImportRunRow::CREATED_BY.eq(user_id))
                .order_asc(ImportRunRow::ID)
                .limit(BATCH)
                .select((ImportRunRow::ID,))
                .all()
                .await?;
            if runs.is_empty() {
                transaction.rollback().await?;
                break;
            }
            deleted +=
                delete_runs(&transaction, runs.into_iter().map(|(id,)| id).collect()).await?;
            transaction.commit().await?;
        }
        if deleted > 0 {
            tracing::info!(user_id = %user_id, deleted, "imports of a deleted user deleted");
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl<T: PersonalData + 'static> PersonalData for WithImports<T> {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let mut part = self.0.export(tenant, user_id).await?;
        let runs = tenant
            .db()
            .read()
            .find::<ImportRunRow>()
            .filter(ImportRunRow::CREATED_BY.eq(user_id))
            .order_asc(ImportRunRow::ID)
            .all()
            .await?;
        // Không chép nội dung file hay lỗi từng dòng (thường là dữ liệu của người khác), như phần lượt xuất.
        let runs: Vec<Value> = runs
            .into_iter()
            .map(|row| {
                json!({
                    "id": row.id,
                    "importer": row.importer,
                    "status": row.status,
                    "dry_run": row.dry_run,
                    "file_name": row.file_name,
                    "file_size": row.file_size,
                    "rows_read": row.rows_read,
                    "rows_failed": row.rows_failed,
                    "rows_written": row.rows_written,
                    "created_at": row.created_at,
                    "finished_at": row.finished_at,
                })
            })
            .collect();
        let Value::Object(object) = &mut part else {
            return Err(Error::internal("the kernel's personal data part is not a JSON object"));
        };
        object.insert("imports".to_owned(), Value::Array(runs));
        Ok(part)
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let runs = page.read(read.find::<ImportRunRow>(), ImportRunRow::CREATED_BY).await?;
        Ok(page.merge([self.0.people(tenant, page).await?, runs]))
    }
}
