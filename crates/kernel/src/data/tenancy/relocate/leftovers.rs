//! What a split that ended before its switch could not delete at the target (its database was busy or out of reach): kept
//! as a mark on the failed run, deleted by cancelling that run again.

use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Select,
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

fn failed(condition: Condition) -> Select<Entity> {
    // Có thứ tự: hai bên cùng khoá nhiều lượt (`lock_exclusive`) thì khoá theo một chiều, không deadlock.
    Entity::find().filter(Column::State.eq(FAILED)).filter(condition).order_by_asc(Column::Id)
}

async fn marked<C: ConnectionTrait>(
    control: &C,
    failed: Select<Entity>,
) -> Result<Vec<(Leftover, Options)>, Error> {
    let failed = failed.filter(Column::TargetTenantId.is_not_null()).all(control).await?;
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
    let there = Condition::all().add(Column::PlacementId.eq(placement));
    let found = marked(control, failed(there)).await?;
    Ok(found.into_iter().map(|(left, _)| left).collect())
}

/// What failed splits left of tenant `tenant`, wherever it is.
pub(crate) async fn left_of<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
) -> Result<Vec<Leftover>, Error> {
    let of = Condition::all().add(Column::TargetTenantId.eq(tenant));
    let found = marked(control, failed(of)).await?;
    Ok(found.into_iter().map(|(left, _)| left).collect())
}

/// Nothing a failed split left of `tenant` is at `placement` any more: deleted, or replaced by the tenant's own rows.
/// Through a transaction of the control database; the failed runs stay locked until its end.
pub(crate) async fn leftovers_gone<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
    placement: Uuid,
) -> Result<(), Error> {
    let there = Condition::all()
        .add(Column::TargetTenantId.eq(tenant))
        .add(Column::PlacementId.eq(placement));
    for (left, options) in marked(control, failed(there).lock_exclusive()).await? {
        let options = Options { left: None, ..options }.json()?;
        Entity::update_many()
            .col_expr(Column::Options, Expr::value(options))
            .filter(Column::Id.eq(left.run))
            .exec(control)
            .await?;
    }
    Ok(())
}

/// Takes the failed runs of `tenant` from whoever deletes what they left, before the tenant is created again: refused
/// (`tenancy.relocation_in_progress`) while that party holds one; a party that stalled past its hold loses it, so nothing
/// it does later passes. In the transaction of `control` that creates the tenant: that party takes a run before it looks
/// for the tenant.
pub(super) async fn take_from_deleters<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
) -> Result<(), Error> {
    let of = Condition::all().add(Column::TargetTenantId.eq(tenant));
    let runs = failed(of).lock_exclusive().all(control).await?;
    let now = Timestamp::now();
    if let Some(run) = runs.iter().find(|run| run.runner_until.is_some_and(|until| until > now)) {
        return Err(errors::in_progress(&run.id.to_string()));
    }
    // Chỉ hỏi hạn là chưa đủ: hết hạn mà chưa ai nhận thì bên cũ vẫn gia hạn lại được, rồi xoá dữ liệu của khách mới.
    Entity::update_many()
        .col_expr(Column::Runner, Expr::value(Option::<String>::None))
        .col_expr(Column::RunnerUntil, Expr::value(Option::<Timestamp>::None))
        .filter(Column::Id.is_in(runs.iter().map(|run| run.id)))
        .exec(control)
        .await?;
    Ok(())
}

impl TenantRelocations {
    /// Deletes what the failed run `row` left at its target placement; nothing to do for a run that left nothing. Holds the
    /// run meanwhile, like a step: the branch cannot be split off again until it is over ([`take_from_deleters`]).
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
        // Hỏi SAU khi đã giữ lượt: ai tách lại nhánh này cũng lấy lượt đi trước, nên còn giữ là còn "chưa có khách".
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
        // Khoá mọi lượt theo thứ tự trước, rồi mới hỏi lượt của mình (hai lệnh huỷ cùng một chỗ không chờ vòng nhau).
        leftovers_gone(&control.transaction, tenant, placement).await?;
        self.lease(row, runner).hold_in(&control.transaction).await?;
        control.commit().await?;
        tracing::info!(relocation_id = %row.id, tenant_id = %tenant, "what a failed split left at its target deleted");
        Ok(())
    }
}
