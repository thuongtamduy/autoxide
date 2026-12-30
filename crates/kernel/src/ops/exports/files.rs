//! The files of bulk export in the program's file storage, under the tenant's own prefix:
//! `row-exports/<run>/<attempt>.csv`.

use std::sync::Arc;

use uuid::Uuid;

use crate::error::Error;
use crate::storage::{Storage, TenantStorage};
use crate::tenancy::{DatabaseRegistry, TenantContext};

/// Prefix of the files in a tenant's store.
pub(super) const PREFIX: &str = "row-exports/";

/// The key of the file attempt `attempt` of run `id` writes.
pub(super) fn key(id: Uuid, attempt: Uuid) -> String {
    format!("{PREFIX}{id}/{attempt}.csv")
}

/// The run and the attempt of file `key`, if it is one of these files.
pub(super) fn parse(key: &str) -> Option<(Uuid, Uuid)> {
    let (id, attempt) = key.strip_prefix(PREFIX)?.strip_suffix(".csv")?.split_once('/')?;
    Some((id.parse().ok()?, attempt.parse().ok()?))
}

/// The store of `tenant`; 503 when the program has no file storage.
pub(super) fn store(
    registry: &DatabaseRegistry,
    tenant: &TenantContext,
) -> Result<Arc<TenantStorage>, Error> {
    let shared = registry.shared_storage()?.ok_or_else(|| {
        Error::unavailable(
            "kernel.export_storage_unavailable",
            "Exports need file storage; the `files` module is not installed.",
        )
    })?;
    Ok(Arc::new(TenantStorage::new(shared, tenant)))
}

/// Deletes every file of run `id`, of any attempt. An error leaves the rest: call again.
pub(super) async fn delete_run(store: &TenantStorage, id: Uuid) -> Result<(), Error> {
    for key in store.keys_with_prefix(&format!("{PREFIX}{id}/")).await? {
        store.delete(&key).await?;
    }
    Ok(())
}
