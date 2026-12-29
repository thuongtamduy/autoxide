//! What stops the upgrade from 0.9. A migration may refuse only while it is the first pending one of its module: later, the
//! old release could no longer open the database. So everything the kernel's later migrations need ([`super::limits`],
//! [`super::dropped`]) is checked here, by the first of them, and reported in one go.

use super::{dropped, limits};
use crate::db::MigrationDb;
use crate::error::Error;
use crate::migration::DataStep;

/// Stops the upgrade while version 0.9 is still needed: the message names every tenant or plan concerned and what to do
/// with it.
pub(super) struct Refuse;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[async_trait::async_trait]
impl DataStep for Refuse {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut todo = Vec::new();
        dropped::left(db, &mut todo).await?;
        limits::unclear(db, &mut todo).await?;
        if todo.is_empty() {
            return Ok(());
        }
        Err(Error::internal(format!(
            "this version keeps every tenant in the installation's one database, no longer moves, splits or merges \
             tenants, has no sandboxes, and turns every module and feature on for every tenant (limits per tenant \
             replace plans); only version 0.9 can finish or change what is left. Nothing was changed: go back to version \
             0.9, do the following there, then upgrade again. {}",
            todo.join("; ")
        )))
    }
}
