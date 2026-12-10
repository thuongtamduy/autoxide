//! What blocks an erasure, and the copies of the tenant's data on placements other than its own.
//!
//! A move with `keep_source` leaves the tenant's rows at the old placement (a backup copy deleted later with
//! `purge`), and an aborted move whose target could not be cleaned leaves the rows copied there. Erasing only the
//! tenant's current placement would leave those copies behind, so an erasure deletes them too (every placement a
//! move of the tenant ever touched) and refuses to run while a move or a split / merge of the tenant is unfinished.

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::delete_files;
use crate::database::Database;
use crate::error::{Error, ErrorKind};
use crate::tenancy::admin::TenantAdmin;
use crate::tenancy::{PlacementId, TenantId};
use crate::transfer::{TenantTables, same_database};

/// A copy of the tenant's data deleted at a placement other than its own (left by a move with `keep_source`, or
/// by an aborted move).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantErasedCopy {
    /// Name of the placement that kept the copy.
    #[schema(example = "old-db")]
    pub placement: String,
    /// Rows deleted there.
    pub rows: u64,
    /// Files deleted from the placement's own file storage.
    pub files: u64,
}

/// A move (`kernel_tenant_moves`) or a split / merge (`kernel_relocations`) of the tenant is unfinished.
pub(crate) fn tenant_erase_moving(run: Uuid) -> Error {
    Error::new(
        ErrorKind::Conflict,
        "tenant_erase_moving",
        "The tenant has an unfinished move or split / merge (`{run}`): its data may be on two placements. Finish \
         it (run it again) or abort it, then delete the tenant.",
    )
    .with_param("run", run.to_string())
}

/// A placement that keeps a copy of the tenant's data cannot be reached: nothing is deleted.
pub(crate) fn tenant_erase_copy_unreachable(placement: &str, error: &str) -> Error {
    Error::unavailable(
        "tenant_erase_copy_unreachable",
        "The placement `{placement}` still keeps a copy of the tenant's data and cannot be reached: {error}. \
         Nothing was deleted and the tenant stays suspended; fix the placement and delete the tenant again.",
    )
    .with_param("placement", placement)
    .with_param("error", error)
}

/// A placement holding a copy, opened: its database, the tenant-level tables there, its own file storage.
pub(super) struct CopyAt {
    name: String,
    database: Database,
    tables: TenantTables,
    store: Option<std::sync::Arc<dyn crate::storage::Storage>>,
}

impl TenantAdmin {
    /// The unfinished move or split / merge of `tenant`, if any (read from the latest committed rows).
    pub(super) async fn unfinished_run(&self, tenant: Uuid) -> Result<Option<Uuid>, Error> {
        let control = self.registry().control().write();
        let moves = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("kernel_tenant_moves"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
            .and_where(Expr::col(Alias::new("state")).is_in(crate::tenancy::moves::UNFINISHED))
            .to_owned();
        if let Some(row) = control.query_one(&moves).await? {
            return Ok(Some(row.try_get::<Uuid>("", "id")?));
        }
        let relocations = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("kernel_relocations"))
            .cond_where(
                sea_orm::Condition::any()
                    .add(Expr::col(Alias::new("source_tenant_id")).eq(tenant))
                    .add(Expr::col(Alias::new("target_tenant_id")).eq(tenant)),
            )
            .and_where(
                Expr::col(Alias::new("state"))
                    .is_in(crate::tenancy::relocate::RELOCATION_UNFINISHED),
            )
            .to_owned();
        match control.query_one(&relocations).await? {
            Some(row) => Ok(Some(row.try_get::<Uuid>("", "id")?)),
            None => Ok(None),
        }
    }

    /// The placements other than `current` that may still keep a copy of `tenant` (the source of a finished move
    /// with `keep_source` not purged yet, the target of an aborted move whose copied rows could not be deleted),
    /// opened: database, tables and file storage, so that one that cannot be reached stops the erasure
    /// (`tenant_erase_copy_unreachable`) before anything is deleted. A placement on the same database as `live` is
    /// left out: the erasure itself cleans that database.
    pub(super) async fn copies(
        &self,
        tenant: Uuid,
        current: Uuid,
        live: &Database,
    ) -> Result<Vec<CopyAt>, Error> {
        let control = self.registry().control().write();
        let state = |state: &str| Expr::col(Alias::new("state")).eq(state);
        let select = Query::select()
            .columns([
                Alias::new("from_placement_id"),
                Alias::new("to_placement_id"),
                Alias::new("state"),
            ])
            .from(Alias::new("kernel_tenant_moves"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
            .cond_where(
                sea_orm::Condition::any()
                    .add(state("done").and(Expr::col(Alias::new("keep_source")).eq(true)))
                    .add(state("aborted").and(Expr::col(Alias::new("error")).is_not_null())),
            )
            .to_owned();
        let mut ids: Vec<Uuid> = Vec::new();
        for row in control.query_all(&select).await? {
            let kept = row.try_get::<String>("", "state")? == "done";
            let id: Uuid =
                row.try_get("", if kept { "from_placement_id" } else { "to_placement_id" })?;
            if id != current && !ids.contains(&id) {
                ids.push(id);
            }
        }
        let setup = self.setup()?;
        let (modules, control_plane) = setup.tenant_tables()?;
        let mut copies = Vec::with_capacity(ids.len());
        for id in ids {
            let name = self.placement_name(id).await?;
            let unreachable = |error: String| tenant_erase_copy_unreachable(&name, &error);
            let database = self
                .registry()
                .placement_database(PlacementId::from_uuid(id))
                .await
                .map_err(|error| unreachable(error.message()))?;
            if same_database(live, &database)
                .await
                .map_err(|error| unreachable(error.to_string()))?
            {
                continue;
            }
            // Đọc bảng ngay (chạy truy vấn thật trên database đó) và mở nơi lưu file: không với tới thì dừng ở đây.
            let tables = TenantTables::read(&database, &database, &modules, &control_plane)
                .await
                .map_err(|error| unreachable(error.to_string()))?;
            let store = self
                .registry()
                .placement_storage(PlacementId::from_uuid(id))
                .await
                .map_err(|error| unreachable(error.message()))?;
            copies.push(CopyAt { name, database, tables, store });
        }
        Ok(copies)
    }

    async fn placement_name(&self, id: Uuid) -> Result<String, Error> {
        let select = Query::select()
            .column(Alias::new("name"))
            .from(Alias::new("kernel_placements"))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        let row = self.registry().control().write().query_one(&select).await?;
        Ok(match row {
            Some(row) => row.try_get::<String>("", "name")?,
            None => id.to_string(),
        })
    }

    /// Deletes every row of `tenant` at `copy` (retained tables too: the tenant's own placement keeps the rows the
    /// law requires) and the files under `tenants/<id>/` in the placement's own file storage.
    pub(super) async fn erase_copy(
        &self,
        copy: &CopyAt,
        tenant: TenantId,
    ) -> Result<TenantErasedCopy, Error> {
        let unreachable = |error: String| tenant_erase_copy_unreachable(&copy.name, &error);
        let transaction = copy.database.begin_write().await?;
        let rows = copy
            .tables
            .delete(&transaction, tenant, |_| true)
            .await
            .map_err(|error| unreachable(error.to_string()))?;
        transaction.commit().await?;
        let mut files = 0;
        if let Some(store) = &copy.store {
            files = delete_files(&**store, &format!("tenants/{}/", tenant.as_uuid()))
                .await
                .map_err(|error| unreachable(error.message()))?;
        }
        tracing::warn!(tenant_id = %tenant, placement = %copy.name, rows, files, "copy of an erased tenant's data deleted");
        Ok(TenantErasedCopy { placement: copy.name.clone(), rows, files })
    }
}
