//! Exports when a tenant is split or merged: no run travels, and none of the source tenant's survives. A file made before
//! may hold rows that now belong to the other tenant, so it must not be downloaded any more.

use crate::data::tenancy::relocate::{RelocateTable, RelocationContext, TableReport};
use crate::db::TenantKey;
use crate::error::Error;

use super::rows::ExportRunRow;

/// The policy of `kernel_exports`.
pub(crate) struct ExportTable;

#[async_trait::async_trait]
impl RelocateTable for ExportTable {
    async fn plan(&self, _: &RelocationContext) -> Result<TableReport, Error> {
        Ok(TableReport::rows(0))
    }

    async fn copy_into(&self, _: &RelocationContext) -> Result<u64, Error> {
        Ok(0)
    }

    // Chạy trước khi khách nguồn của lượt tách phục vụ lại. Mất dòng là hết tải được ngay, và lượt đang chạy tự dừng; file thì
    // job dọn của khách xoá (không còn lượt nào cần), hay lượt gộp xoá cùng mọi file của khách nguồn.
    async fn clean_from(&self, context: &RelocationContext) -> Result<u64, Error> {
        let transaction = context.begin_source().await?;
        let deleted = transaction
            .delete::<ExportRunRow>()
            .filter(ExportRunRow::TENANT_ID.eq(TenantKey::new(context.source_tenant())))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(deleted)
    }
}
