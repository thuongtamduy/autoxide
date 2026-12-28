//! The tenant a split was creating when it gave up: it never served, and its id is the branch's. Left behind, the branch could not be split again.
//! The split that gives up deletes it; when its placement does not answer then, the next split of that branch does.

use super::freeze::NotNow;
use super::*;
use crate::tenancy::erasure::{CONTROL_TABLES, delete_tenant_files};

/// A tenant a split was creating.
pub(super) struct Unborn {
    id: Uuid,
    /// Nothing of it is left at its placement.
    cleared: bool,
}

/// Whether tenant `row` is what a failed split left behind.
pub(in crate::data::tenancy::relocate) async fn is_left_over<C: sea_orm::ConnectionTrait>(
    connection: &C,
    row: &TenantRow,
) -> Result<bool, Error> {
    let statuses = [TenantStatus::Provisioning.as_str(), TenantStatus::Abandoned.as_str()];
    if !statuses.contains(&row.status.as_str()) {
        return Ok(false);
    }
    // Lượt đang dở của chính nhánh này (nếu có) do `holding_run` chặn.
    let split = store::Entity::find()
        .filter(Column::TargetTenantId.eq(row.id))
        .filter(Column::Kind.eq(RelocationKind::Split.as_str()))
        .filter(Column::State.eq(store::FAILED));
    Ok(split.one(connection).await?.is_some())
}

impl TenantRelocations {
    /// The tenant split `row` was creating, with what was copied for it deleted; `None` when there is none.
    pub(super) async fn unborn(
        &self,
        row: &Model,
        kind: RelocationKind,
    ) -> Result<Option<Unborn>, Error> {
        if kind != RelocationKind::Split {
            return Ok(None);
        }
        let found = plane(self.control())
            .read_latest()
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(row.target_tenant_id.unwrap_or_default()))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
            .one()
            .await?;
        let Some(tenant) = found else { return Ok(None) };
        let cleared = match self.clear(&tenant).await {
            Ok(()) => true,
            // Đích hỏng hẳn là lý do hay gặp để lùi: khách nguồn không chờ nó.
            Err(error) => {
                tracing::warn!(relocation_id = %row.id, tenant_id = %tenant.id, code = error.code(), %error, "what a failed split copied could not be deleted; the next split of that branch deletes it, or erase that tenant");
                false
            }
        };
        Ok(Some(Unborn { id: tenant.id, cleared }))
    }

    async fn clear(&self, tenant: &TenantRow) -> Result<(), Error> {
        let id = TenantId::from_uuid(tenant.id);
        let placement = PlacementId::from_uuid(tenant.placement_id);
        let database = self.registry.placement_database(placement).await?;
        let tables = self.tables(&database, &database, false).await?;
        let transaction = database.begin_write().await?;
        tables.delete(&transaction, id, |_| true).await.map_err(transfer)?;
        transaction.commit().await?;
        delete_tenant_files(&self.registry, tenant.id, tenant.placement_id, &Default::default())
            .await?;
        self.data_keys.destroy_tenant(&database, id).await
    }

    /// Removes `unborn` from the tenants, in the transaction `control`. One that could not be cleared, or that got a child tenant meanwhile, is set
    /// aside (`abandoned`): it is never served.
    pub(super) async fn remove_unborn(
        &self,
        control: &crate::db::GlobalTx,
        unborn: &Unborn,
    ) -> Result<(), Error> {
        crate::tenancy::admin::lock_tree(control).await?;
        let children = control.find::<TenantRow>().filter(TenantRow::PARENT_ID.eq(Some(unborn.id)));
        if !unborn.cleared || children.exists().await? {
            let (from, to) = (TenantStatus::Provisioning, TenantStatus::Abandoned);
            self.set_status(control, &[unborn.id], &[from], to).await?;
            return Ok(());
        }
        for table in CONTROL_TABLES {
            let delete = Query::delete()
                .from_table(Alias::new(table))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(unborn.id))
                .to_owned();
            sea_orm::ConnectionTrait::execute(&control.transaction, &delete).await?;
        }
        let unserved = [TenantStatus::Provisioning, TenantStatus::Abandoned];
        control
            .delete::<TenantRow>()
            .filter(TenantRow::ID.eq(unborn.id))
            .filter(TenantRow::STATUS.is_in(unserved.map(|status| status.as_str().to_owned())))
            .exec()
            .await?;
        self.registry.invalidate(TenantId::from_uuid(unborn.id));
        Ok(())
    }

    /// Deletes what an earlier split of the same branch left behind, before the tenants of split `row` freeze.
    pub(super) async fn clear_left_over(
        &self,
        row: &Model,
        kind: RelocationKind,
    ) -> Result<(), NotNow> {
        if kind != RelocationKind::Split {
            return Ok(());
        }
        let branch = row.org_id.unwrap_or_default();
        let control = plane(self.control());
        let find = async || {
            let read = control.read_latest();
            read.find::<TenantRow>().filter(TenantRow::ID.eq(branch)).one().await
        };
        let Some(left) = find().await? else { return Ok(()) };
        if !is_left_over(self.control().write(), &left).await? {
            return Err(NotNow::Never(errors::tenant_exists(&branch.to_string())));
        }
        self.clear(&left).await?;
        let write = self.begin_control().await?;
        self.remove_unborn(&write, &Unborn { id: left.id, cleared: true }).await?;
        write.commit().await?;
        match find().await? {
            // Có khách con: xoá hẳn nó là việc của người vận hành.
            Some(_) => Err(NotNow::Never(errors::tenant_exists(&branch.to_string()))),
            None => Ok(()),
        }
    }
}
