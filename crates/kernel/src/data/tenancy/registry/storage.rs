//! File storage of the registry: the shared storage and each placement's own storage (sealed settings, client cached
//! per placement). Split from `registry.rs` by responsibility.

use super::*;

/// A file storage and the tenants that use it (the orphan-file cleanup job scans each storage): the shared
/// storage (`placement = None`) or a placement's own storage.
#[derive(Clone)]
#[non_exhaustive]
pub struct FileStore {
    pub placement: Option<PlacementId>,
    pub storage: Arc<dyn Storage>,
}

impl FileStore {
    /// Tenant `tenant` stores files here (keys of other tenants found here, e.g. copies left over after a
    /// move, are not the concern of this scan).
    pub fn serves(&self, tenant: &TenantContext) -> bool {
        tenant.storage_placement() == self.placement
    }
}

/// The shared storage and the opener for own storage (published by the `files` module; filled after every module starts).
pub(super) struct StorageSlot {
    pub(super) shared: Option<Arc<dyn Storage>>,
    pub(super) opener: Option<Arc<dyn StorageOpener>>,
}

impl DatabaseRegistry {
    /// The shared storage (`shared`, of the `files` module) and the opener for a placement's own storage
    /// (`opener`). Set once (`Modules::start_in` sets it after every module starts); later calls are ignored.
    pub(crate) fn use_storage(
        &self,
        shared: Option<Arc<dyn Storage>>,
        opener: Option<Arc<dyn StorageOpener>>,
    ) {
        let _ = self.0.storage.set(StorageSlot { shared, opener });
    }

    /// The shared file storage (configuration of the `files` module), if a module publishes it.
    pub fn shared_storage(&self) -> Option<Arc<dyn Storage>> {
        self.0.storage.get().and_then(|slot| slot.shared.clone())
    }

    /// Opens the value `sealed` (the `storage_sealed` column of placement `id`).
    pub(crate) async fn storage_location(
        &self,
        id: PlacementId,
        sealed: &str,
    ) -> Result<StorageLocation, Error> {
        let plain =
            self.sealer().await?.open(NO_TENANT, PLACEMENT_STORAGE, &id.to_string(), sealed)?;
        serde_json::from_slice(&plain).map_err(|_| {
            Error::internal(format!(
                "placement {id}: the stored file storage settings are not valid"
            ))
        })
    }

    /// The own file storage of placement `id` (re-reads the table); `None`: the placement uses the shared storage.
    pub(crate) async fn placement_storage(
        &self,
        id: PlacementId,
    ) -> Result<Option<Arc<dyn Storage>>, Error> {
        if id == MAIN_PLACEMENT {
            return Ok(None);
        }
        let select = Query::select()
            .column(Alias::new("storage_sealed"))
            .from(Alias::new("kernel_placements"))
            .and_where(Expr::col(Alias::new("id")).eq(id.as_uuid()))
            .to_owned();
        let row = self.0.control.read().query_one(&select).await?;
        let row = row.ok_or_else(|| errors::tenant_placement_not_found(&id.to_string()))?;
        let sealed: Option<String> = row.try_get("", "storage_sealed")?;
        match sealed {
            Some(sealed) => self.open_storage(id, &sealed).await.map(Some),
            None => Ok(None),
        }
    }

    /// The own storage built from `sealed` of placement `id`, through the cache.
    pub(super) async fn open_storage(
        &self,
        id: PlacementId,
        sealed: &str,
    ) -> Result<Arc<dyn Storage>, Error> {
        let cached = lock(&self.0.stores).get(&id).cloned();
        if let Some((known, store)) = cached
            && known == sealed
        {
            return Ok(store);
        }
        let location = self.storage_location(id, sealed).await?;
        let opener =
            self.0.storage.get().and_then(|slot| slot.opener.clone()).ok_or_else(|| {
                Error::internal(format!(
                    "placement {id} has its own file storage, but no module opens file storage \
                 (register the `files` module)"
                ))
            })?;
        let store = opener.open(&location)?;
        lock(&self.0.stores).insert(id, (sealed.to_owned(), store.clone()));
        Ok(store)
    }

    /// Every file storage: `shared` (the shared storage), then each placement's own storage, by name.
    /// An own storage that cannot be opened is skipped (logged); the next round retries.
    pub async fn file_stores(&self, shared: Arc<dyn Storage>) -> Result<Vec<FileStore>, Error> {
        let mut all = vec![FileStore { placement: None, storage: shared }];
        if self.0.mode == TenancyMode::Single {
            return Ok(all);
        }
        let select = Query::select()
            .columns(["id", "storage_sealed"].map(Alias::new))
            .from(Alias::new("kernel_placements"))
            .and_where(Expr::col(Alias::new("id")).ne(MAIN_PLACEMENT.as_uuid()))
            .and_where(Expr::col(Alias::new("storage_sealed")).is_not_null())
            .order_by(Alias::new("name"), sea_orm::sea_query::Order::Asc)
            .to_owned();
        for row in self.0.control.read().query_all(&select).await? {
            let id = PlacementId::from_uuid(row.try_get::<Uuid>("", "id")?);
            let sealed: String = row.try_get("", "storage_sealed")?;
            match self.open_storage(id, &sealed).await {
                Ok(storage) => all.push(FileStore { placement: Some(id), storage }),
                Err(error) => {
                    tracing::warn!(placement_id = %id, error = %error, "cannot open the placement's file storage");
                }
            }
        }
        Ok(all)
    }
}
