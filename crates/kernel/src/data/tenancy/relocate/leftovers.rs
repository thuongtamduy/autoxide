//! What a split that ended before its switch could not delete at the target (its database was busy or out of reach): kept
//! as a mark on the failed run, deleted by cancelling that run again.

use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use uuid::Uuid;

use super::run::TenantRelocations;
use super::store::{Column, Entity, FAILED, Model, Options};
use super::{errors, lease};
use crate::db::Queries as _;
use crate::error::Error;
use crate::tenancy::admin::TenantRow;
use crate::tenancy::erasure::unfinished_run;
use crate::tenancy::moves::free_for;
use crate::time::Timestamp;

/// Rows and files under the id of a tenant that never opened, at one placement.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Leftover {
    pub(crate) run: Uuid,
    pub(crate) tenant: Uuid,
    pub(crate) placement: Uuid,
}

async fn marked<C: ConnectionTrait>(
    control: &C,
    condition: Condition,
) -> Result<Vec<(Leftover, Options)>, Error> {
    let failed = Entity::find()
        .filter(Column::State.eq(FAILED))
        .filter(Column::TargetTenantId.is_not_null())
        .filter(condition)
        .all(control)
        .await?;
    let mut found = Vec::new();
    for row in failed {
        let options = Options::parse(&row.options)?;
        if let (Some(tenant), Some(placement), true) =
            (row.target_tenant_id, row.placement_id, options.left.is_some())
        {
            found.push((Leftover { run: row.id, tenant, placement }, options));
        }
    }
    Ok(found)
}

/// What failed splits left at placement `placement`.
pub(crate) async fn left_at<C: ConnectionTrait>(
    control: &C,
    placement: Uuid,
) -> Result<Vec<Leftover>, Error> {
    let found = marked(control, Condition::all().add(Column::PlacementId.eq(placement))).await?;
    Ok(found.into_iter().map(|(left, _)| left).collect())
}

/// What failed splits left of tenant `tenant`, wherever it is.
pub(crate) async fn left_of<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
) -> Result<Vec<Leftover>, Error> {
    let found = marked(control, Condition::all().add(Column::TargetTenantId.eq(tenant))).await?;
    Ok(found.into_iter().map(|(left, _)| left).collect())
}

/// Nothing a failed split left of `tenant` is at `placement` any more: deleted, or replaced by the tenant's own rows.
pub(crate) async fn leftovers_gone<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
    placement: Uuid,
) -> Result<(), Error> {
    let there = Condition::all()
        .add(Column::TargetTenantId.eq(tenant))
        .add(Column::PlacementId.eq(placement));
    for (left, options) in marked(control, there).await? {
        let options = Options { left: None, ..options }.json()?;
        Entity::update_many()
            .col_expr(Column::Options, Expr::value(options))
            .filter(Column::Id.eq(left.run))
            .exec(control)
            .await?;
    }
    Ok(())
}

/// Refused (`tenancy.relocation_in_progress`) while a party deletes what a failed split left of `tenant`. The failed runs
/// stay locked until the end of the transaction of `control`: that party takes one of them before it looks for a tenant.
pub(super) async fn none_deleting<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
) -> Result<(), Error> {
    let failed = Entity::find()
        .filter(Column::State.eq(FAILED))
        .filter(Column::TargetTenantId.eq(tenant))
        .order_by_asc(Column::Id)
        .lock_exclusive()
        .all(control)
        .await?;
    let now = Timestamp::now();
    match failed.iter().find(|run| run.runner_until.is_some_and(|until| until > now)) {
        Some(run) => Err(errors::in_progress(&run.id.to_string())),
        None => Ok(()),
    }
}

impl TenantRelocations {
    /// Deletes what the failed run `row` left at its target placement; nothing to do for a run that left nothing. Holds the
    /// run meanwhile, like a step: the branch cannot be split off again until it is over ([`none_deleting`]).
    pub(super) async fn delete_leftovers(&self, row: &Model, runner: &str) -> Result<(), Error> {
        let options = Options::parse(&row.options)?;
        let (Some(_), Some(tenant), Some(placement)) =
            (options.left, row.target_tenant_id, row.placement_id)
        else {
            return Ok(());
        };
        let at = Timestamp::now();
        let taken = Entity::update_many()
            .col_expr(Column::Runner, Expr::value(runner))
            .col_expr(Column::RunnerUntil, Expr::value(at + lease::TERM))
            .filter(Column::Id.eq(row.id))
            .filter(Column::State.eq(FAILED))
            .filter(free_for(runner, at, Column::Runner, Column::RunnerUntil))
            .exec(self.control().write())
            .await?;
        if taken.rows_affected != 1 {
            return Err(errors::in_progress(&row.id.to_string()));
        }
        let work = self.delete_left(row, runner, tenant, placement);
        let deleted = self.holding(row.id, runner, work).await;
        let released = self.release(row.id, runner).await;
        deleted?;
        released
    }

    async fn delete_left(
        &self,
        row: &Model,
        runner: &str,
        tenant: Uuid,
        placement: Uuid,
    ) -> Result<(), Error> {
        // Hỏi SAU khi đã giữ lượt: từ đây không ai tách lại nhánh này được, nên "chưa có khách" còn đúng tới lúc xong.
        let control = self.control().fresh_connection();
        if let Some(run) = unfinished_run(control, tenant).await? {
            return Err(errors::in_progress(&run.id().to_string()));
        }
        let plane = crate::tenancy::admin::plane(self.control());
        let latest = plane.read_latest();
        let owner = latest.find::<TenantRow>().filter(TenantRow::ID.eq(tenant)).one().await?;
        match owner {
            None => {
                let lease = self.lease(row, runner);
                let (transaction, at_control) = self.delete_copied(row).await?;
                lease.commit(transaction, at_control).await?;
                crate::tenancy::erasure::delete_tenant_files(
                    &self.registry,
                    tenant,
                    placement,
                    &Default::default(),
                    Some(&lease),
                )
                .await?;
            }
            // Nhánh đã tách lại vào đúng chỗ này (bước chép xoá phần sót trước khi ghi): dòng ở đây là của khách đó.
            Some(owner) if owner.placement_id == placement => {}
            Some(owner) => {
                let at = self.placement_row(placement).await?.name;
                return Err(errors::left_copy(&row.id.to_string(), &owner.slug, &at));
            }
        }
        let control = self.begin_control().await?;
        self.lease(row, runner).hold_in(&control.transaction).await?;
        leftovers_gone(&control.transaction, tenant, placement).await?;
        control.commit().await?;
        tracing::info!(relocation_id = %row.id, tenant_id = %tenant, "what a failed split left at its target deleted");
        Ok(())
    }
}
