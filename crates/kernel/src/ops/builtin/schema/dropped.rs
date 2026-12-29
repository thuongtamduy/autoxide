//! What version 0.9 could do with tenants and this version cannot: put a tenant in a database of its own (a placement) and
//! move it there, split a branch off a tenant, merge one tenant into another, copy a tenant into a sandbox, put a tenant
//! below another one.
//! [`FlatTenants`] removes their tables and columns.
//!
//! The upgrade stops, changing nothing, while something is left that only 0.9 can finish or clean up
//! ([`Refuse`]). What 0.9 still means for the data stays in three places:
//!
//! - `kernel_tenants.data_shared_until`: until when the tenant's data was in one place with another tenant's (the end
//!   of its last split or merge). A person's account may have existed on both sides until then.
//! - A tenant merged into another one becomes `abandoned`: its data is with the tenant that received it, and all that
//!   is left to do with it is to delete it for good.
//! - `kernel_tenants.child_until`: when the upgrade took the tenant from below another one. People of the tenant above
//!   could work in it; a module looks again at what they left running
//!   ([`MigrationDb::former_child_tenants`](crate::db::MigrationDb::former_child_tenants)).

use super::control;
use crate::db::MigrationDb;
use crate::error::Error;
use crate::migration::{DataStep, Migration, Plan};

pub(super) mod moves;
mod placements;
mod sandboxes;
mod tree;

pub(crate) struct FlatTenants;

impl Migration for FlatTenants {
    fn name(&self) -> &'static str {
        "m0014_flat_tenants"
    }

    fn refuse(&self) -> Option<Box<dyn DataStep>> {
        Some(Box::new(Refuse))
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bản này đòi dừng mọi máy chủ 0.9 trước khi nâng cấp, nên không bản cũ nào còn đọc các bảng và
        // cột bỏ ở đây.
        // Trước `moves`: còn cần sổ các lượt gộp.
        tree::remember(plan);
        moves::up(plan);
        sandboxes::up(plan);
        tree::up(plan);
        placements::up(plan);
    }

    fn down(&self, plan: &mut Plan) {
        tree::down(plan);
        sandboxes::down(plan);
        moves::down(plan);
        // Cuối cùng: dựng lại cả bảng `kernel_tenants` theo hình dạng của bản 0.9.
        placements::down(plan);
    }
}

/// Stops the upgrade while 0.9 is still needed: the message names every tenant concerned and what to do with it.
struct Refuse;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[async_trait::async_trait]
impl DataStep for Refuse {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut todo = Vec::new();
        placements::elsewhere(db, &mut todo).await?;
        moves::unfinished(db, &mut todo).await?;
        sandboxes::left(db, &mut todo).await?;
        if todo.is_empty() {
            return Ok(());
        }
        Err(Error::internal(format!(
            "this version keeps every tenant in the installation's one database, no longer moves, splits or merges \
             tenants and has no sandboxes; only version 0.9 can finish or clean up what is left. Nothing was changed: go \
             back to version 0.9, do the following there, then upgrade again. {}",
            todo.join("; ")
        )))
    }
}

#[cfg(test)]
mod tests;
