//! Tenants that version 0.9 kept below another one, for the migrations of modules.

use uuid::Uuid;

use super::TenantId;
use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;

impl MigrationDb<'_> {
    /// The tenants that were below another one when this installation was upgraded from 0.9, and those such a tenant had
    /// been merged into; none on an installation that never had any. People of the tenant above could be let into them
    /// and no longer can: a module whose table keeps something such a person set up, and that goes on without them (a
    /// webhook), looks at it again in a migration.
    //
    // Kernel nâng cấp trước mọi module, nên lúc migration của module chạy thì cây khách đã mất: đây là dấu còn lại.
    #[autoxide_macros::unstable_pub]
    pub async fn former_child_tenants(&self) -> Result<Vec<TenantId>, Error> {
        let sql = "SELECT id FROM kernel_tenants WHERE child_until IS NOT NULL ORDER BY id";
        let rows = self.sql(sql).all::<(Uuid,)>().await?;
        Ok(rows.into_iter().map(|(id,)| TenantId::from_uuid(id)).collect())
    }
}
