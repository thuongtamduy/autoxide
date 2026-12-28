//! Stored files of what travels: listed, copied before the rows, checked before the clean step, deleted at the source last.

use super::*;
use crate::tenancy::moves::Paced;

impl TenantRelocations {
    /// File storage of placement `placement`: its own storage, or the shared storage; `None` when the
    /// installation has no file storage (no module provides one).
    async fn store_of(
        &self,
        placement: Uuid,
    ) -> Result<Option<std::sync::Arc<dyn crate::storage::Storage>>, Error> {
        let own = self.registry.placement_storage(PlacementId::from_uuid(placement)).await?;
        Ok(own.or_else(|| self.registry.shared_storage()))
    }

    /// Files of what travels: keys `tenants/<source>/<module>/<id>/…` where `<id>` is a row that goes
    /// (split), or every file of the tenant (merge), together with the new key under `tenants/<target>/`.
    pub(super) async fn blobs(
        &self,
        context: &RelocationContext,
        source_placement: Uuid,
    ) -> Result<Vec<(String, String)>, Error> {
        let Some(store) = self.store_of(source_placement).await? else { return Ok(Vec::new()) };
        let from = format!("tenants/{}/", context.source_tenant());
        let to = format!("tenants/{}/", context.target_tenant());
        let mut found = Vec::new();
        for key in store.keys_with_prefix(&from).await? {
            let Some(rest) = key.strip_prefix(&from) else { continue };
            let owner = rest.split('/').nth(1).and_then(|id| id.parse::<Uuid>().ok());
            if owner.is_some_and(|id| context.moved(id)) {
                found.push((key.clone(), format!("{to}{rest}")));
            }
        }
        Ok(found)
    }

    /// Copies the files of what travels to the target's storage (overwriting files with the same key). Returns the file count.
    pub(super) async fn copy_blobs(
        &self,
        context: &RelocationContext,
        source_placement: Uuid,
        target_placement: Uuid,
    ) -> Result<u64, Error> {
        let blobs = self.blobs(context, source_placement).await?;
        let (Some(from), Some(to)) =
            (self.store_of(source_placement).await?, self.store_of(target_placement).await?)
        else {
            return Ok(0);
        };
        let mut check = Paced::default();
        for (key, moved) in &blobs {
            if check.due() {
                context.hold().await?;
            }
            // File biến mất giữa lúc liệt kê và lúc đọc (khách không phục vụ, chỉ job dọn xoá):
            // bỏ qua.
            let Some(file) = from.get(key).await? else { continue };
            to.put(moved, file.content).await?;
        }
        Ok(blobs.len() as u64)
    }

    /// How many files of what travels are not in the target's storage.
    pub(super) async fn blobs_missing(
        &self,
        context: &RelocationContext,
        prepared: &Prepared,
    ) -> Result<usize, Error> {
        let Some(to) = self.store_of(prepared_target_placement(prepared)).await? else {
            return Ok(0);
        };
        let blobs = self.blobs(context, prepared.source.placement_id).await?;
        if blobs.is_empty() {
            return Ok(0);
        }
        let prefix = format!("tenants/{}/", context.target_tenant());
        let there: std::collections::HashSet<String> =
            to.keys_with_prefix(&prefix).await?.into_iter().collect();
        Ok(blobs.iter().filter(|(_, moved)| !there.contains(moved)).count())
    }

    /// Deletes at the source the files already copied to the target (only files the target already has). Split: only those
    /// of rows the source no longer has, so that a file both tenants keep stays, and so that a clean step run again after
    /// it deleted the rows still finds them.
    pub(super) async fn clean_blobs(
        &self,
        (tables, resolved): (&TenantTables, &[Resolved]),
        context: &RelocationContext,
        source_placement: Uuid,
        target_placement: Uuid,
    ) -> Result<u64, Error> {
        let (Some(from), Some(to)) =
            (self.store_of(source_placement).await?, self.store_of(target_placement).await?)
        else {
            return Ok(0);
        };
        let blobs = match context.kind() {
            RelocationKind::Merge => self.blobs(context, source_placement).await?,
            RelocationKind::Split => ownerless(tables, resolved, context, &*from).await?,
        };
        let mut deleted = 0;
        let mut check = Paced::default();
        for (key, moved) in &blobs {
            if check.due() {
                context.hold().await?;
            }
            if to.get(moved).await?.is_some() {
                from.delete(key).await?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

/// The files of the source tenant kept under the ID of a row it no longer has, each with its key at the target. Rows of
/// the tables whose rows travel count: a table that stays may hold the same ID for something else (the upload a file came
/// from).
async fn ownerless(
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
    store: &dyn crate::storage::Storage,
) -> Result<Vec<(String, String)>, Error> {
    let from = format!("tenants/{}/", context.source_tenant());
    let to = format!("tenants/{}/", context.target_tenant());
    let mut files: Vec<(Uuid, String, String)> = Vec::new();
    for key in store.keys_with_prefix(&from).await? {
        if let Some(rest) = key.strip_prefix(&from)
            && let Some(owner) = rest.split('/').nth(1).and_then(|id| id.parse().ok())
        {
            files.push((owner, key.clone(), format!("{to}{rest}")));
        }
    }
    let owners: Vec<Uuid> = files
        .iter()
        .map(|(owner, ..)| *owner)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut kept = std::collections::HashSet::new();
    if !owners.is_empty() {
        let source = context.source().fresh_connection();
        let backend = sea_orm::ConnectionTrait::get_database_backend(source);
        let ids = ["id".to_owned()];
        let travelling = resolved
            .iter()
            .filter(|table| matches!(table.treatment, Treatment::Select { .. }))
            .map(|table| table.table.as_str());
        for table in travelling.filter(|table| tables.is_uuid_column(table, "id")) {
            let rows =
                tenant_is(context.source_tenant()).add(crate::db::uuids_in(backend, "id", &owners));
            let rows = tables.values(source, table, &ids, rows).await.map_err(transfer)?;
            kept.extend(rows.into_iter().filter_map(|row| row[0].as_deref()?.parse::<Uuid>().ok()));
        }
    }
    files.retain(|(owner, ..)| !kept.contains(owner));
    Ok(files.into_iter().map(|(_, key, moved)| (key, moved)).collect())
}
