//! Exports and a person's own data: the files they made are deleted with their account, and their export of personal data
//! lists the runs.
//
// File của MỘT người có thể chứa dữ liệu của người KHÁC (danh sách khách hàng…): xoá người đó không gỡ được họ khỏi file người khác đã
// xuất. Vì vậy hạn giữ ngắn (`AUTOXIDE_EXPORT_RETENTION_DAYS`), và chỉ người xuất tải được.

use std::sync::Arc;

use serde_json::{Value, json};
use uuid::Uuid;

use super::rows::ExportRunRow;
use super::service::delete_files;
use crate::db::Queries as _;
use crate::error::Error;
use crate::event::{Delivered, EventHandler};
use crate::privacy::{PeoplePage, PersonalData};
use crate::tenancy::{DatabaseRegistry, TenantContext};

/// The kernel's part for one user, `inner` with that person's bulk exports: listed under `exports`; deleted with their
/// files when the account is deleted (on redelivery there is nothing left to delete).
pub(crate) struct WithExports<T> {
    pub(crate) inner: Arc<T>,
    pub(crate) databases: DatabaseRegistry,
}

#[async_trait::async_trait]
impl<T: EventHandler + 'static> EventHandler for WithExports<T> {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.inner.handle(event).await?;
        let Some(user_id) = crate::privacy::deleted_user(event) else { return Ok(()) };
        let tenant = &event.tenant;
        let runs: Vec<(Uuid,)> = tenant
            .db()
            .read_latest()
            .find::<ExportRunRow>()
            .filter(ExportRunRow::CREATED_BY.eq(user_id))
            .select((ExportRunRow::ID,))
            .all()
            .await?;
        if runs.is_empty() {
            return Ok(());
        }
        // Xoá file lỗi thì trả lỗi: event được giao lại và dòng còn đó để tìm ra file.
        let ids: Vec<Uuid> = runs.into_iter().map(|(id,)| id).collect();
        let theirs = || ExportRunRow::CREATED_BY.eq(user_id);
        delete_files(&self.databases, tenant, &ids, theirs).await?;
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction.delete::<ExportRunRow>().filter(theirs()).exec().await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, deleted, "exports of a deleted user deleted");
        Ok(())
    }
}

#[async_trait::async_trait]
impl<T: PersonalData + 'static> PersonalData for WithExports<T> {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let mut part = self.inner.export(tenant, user_id).await?;
        let runs = tenant
            .db()
            .read()
            .find::<ExportRunRow>()
            .filter(ExportRunRow::CREATED_BY.eq(user_id))
            .order_asc(ExportRunRow::ID)
            .all()
            .await?;
        let runs: Vec<Value> = runs
            .into_iter()
            .map(|row| {
                json!({
                    "id": row.id,
                    "exporter": row.exporter,
                    // Chỉ tên bộ lọc: giá trị có thể nói về người khác (tên gõ vào ô tìm).
                    "filters": row.given_filters().map(|given| given.into_keys().collect::<Vec<_>>()),
                    "status": row.status,
                    "rows_written": row.rows_written,
                    "created_at": row.created_at,
                    "expires_at": row.expires_at,
                })
            })
            .collect();
        let Value::Object(object) = &mut part else {
            return Err(Error::internal("the kernel's personal data part is not a JSON object"));
        };
        object.insert("exports".to_owned(), Value::Array(runs));
        Ok(part)
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let runs = page.read(read.find::<ExportRunRow>(), ExportRunRow::CREATED_BY).await?;
        Ok(page.merge([self.inner.people(tenant, page).await?, runs]))
    }
}
