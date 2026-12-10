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

/// A placement holding a copy, with its database.
pub(super) struct Copy {
    id: Uuid,
    name: String,
    database: Database,
}

fn internal(error: impl std::fmt::Display) -> Error {
    Error::internal(error.to_string())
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

    /// Every placement other than `current` that a move of `tenant` used (source or target), opened; a different
    /// database from `live` (the same database is cleaned by the erasure itself). One placement that cannot be
    /// reached: `tenant_erase_copy_unreachable`, before anything is deleted.
    pub(super) async fn copies(
        &self,
        tenant: Uuid,
        current: Uuid,
        live: &Database,
    ) -> Result<Vec<Copy>, Error> {
        let control = self.registry().control().write();
        let select = Query::select()
            .columns([Alias::new("from_placement_id"), Alias::new("to_placement_id")])
            .from(Alias::new("kernel_tenant_moves"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
            .to_owned();
        let mut ids: Vec<Uuid> = Vec::new();
        for row in control.query_all(&select).await? {
            for column in ["from_placement_id", "to_placement_id"] {
                let id: Uuid = row.try_get("", column)?;
                if id != current && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        let mut copies = Vec::with_capacity(ids.len());
        for id in ids {
            let name = self.placement_name(id).await?;
            let database = self
                .registry()
                .placement_database(PlacementId::from_uuid(id))
                .await
                .map_err(|error| tenant_erase_copy_unreachable(&name, &error.message()))?;
            if same_database(live, &database)
                .await
                .map_err(|error| tenant_erase_copy_unreachable(&name, &error.to_string()))?
            {
                continue;
            }
            copies.push(Copy { id, name, database });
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
        copy: &Copy,
        tenant: TenantId,
    ) -> Result<TenantErasedCopy, Error> {
        let setup = self.setup()?;
        let (modules, control_plane) = setup.tenant_tables()?;
        let tables = TenantTables::read(&copy.database, &copy.database, &modules, &control_plane)
            .await
            .map_err(internal)?;
        let transaction = copy.database.begin_write().await?;
        let rows = tables.delete(&transaction, tenant, |_| true).await.map_err(internal)?;
        transaction.commit().await?;
        let mut files = 0;
        if let Some(store) =
            self.registry().placement_storage(PlacementId::from_uuid(copy.id)).await?
        {
            files = delete_files(&*store, &format!("tenants/{}/", tenant.as_uuid())).await?;
        }
        tracing::warn!(tenant_id = %tenant, placement = %copy.name, rows, files, "copy of an erased tenant's data deleted");
        Ok(TenantErasedCopy { placement: copy.name.clone(), rows, files })
    }
}
