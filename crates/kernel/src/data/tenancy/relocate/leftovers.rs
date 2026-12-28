//! What a split that ended before its switch could not delete at the target (its database was busy or out of reach): kept
//! as a mark on the failed run, deleted by cancelling that run again.

use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::errors;
use super::run::TenantRelocations;
use super::store::{Column, Entity, FAILED, Model, Options};
use crate::error::Error;
use crate::tenancy::erasure::{lock_placement_of, unfinished_run};
use crate::tenancy::moves::{Fence, Holder};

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

/// Files of a tenant that never opened, while nobody has started to split it off again.
struct Nobody<'a>(&'a TenantRelocations, Leftover);

#[async_trait::async_trait]
impl Holder for Nobody<'_> {
    async fn still_held(&self) -> Result<(), Error> {
        let Nobody(service, left) = self;
        match service.owner(service.control().write(), left).await? {
            None => Ok(()),
            Some(_) => Err(errors::in_progress(&left.run.to_string())),
        }
    }

    // Không có lease nào giữ chỗ này: hỏi lại trước mỗi file.
    fn stands(&self) -> jiff::SignedDuration {
        jiff::SignedDuration::ZERO
    }
}

impl TenantRelocations {
    /// The placement of the tenant that has the id of `left` now, if any (its row stays locked until the end of the
    /// transaction of `control`); an error while a run of it goes on.
    async fn owner<C: ConnectionTrait>(
        &self,
        control: &C,
        left: &Leftover,
    ) -> Result<Option<Uuid>, Error> {
        let placement = lock_placement_of(control, left.tenant).await?;
        match unfinished_run(control, left.tenant).await? {
            Some(run) => Err(errors::in_progress(&run.id().to_string())),
            None => Ok(placement),
        }
    }

    /// Deletes what the failed run `row` left at its target placement; nothing to do for a run that left nothing.
    pub(super) async fn delete_leftovers(&self, row: &Model) -> Result<(), Error> {
        let options = Options::parse(&row.options)?;
        let (Some(_), Some(tenant), Some(placement)) =
            (options.left, row.target_tenant_id, row.placement_id)
        else {
            return Ok(());
        };
        let left = Leftover { run: row.id, tenant, placement };
        let (transaction, at_control) = self.delete_copied(row).await?;
        // Kiểm SAU khi xoá, ngay trước commit: dòng vừa xoá có từ trước lần kiểm. Lượt tách mới của cùng nhánh bắt đầu sau
        // đó phải đợi khoá của các dòng này, rồi ghi dòng của chính nó.
        let fence = Fence::open(self.control(), transaction, at_control).await?;
        match self.owner(fence.at_control(), &left).await? {
            None => {
                fence.commit().await?;
                crate::tenancy::erasure::delete_tenant_files(
                    &self.registry,
                    tenant,
                    placement,
                    &Default::default(),
                    Some(&Nobody(self, left)),
                )
                .await?;
            }
            // Nhánh đã tách lại vào đúng chỗ này (bước chép xoá phần sót trước khi ghi): dòng ở đây là của khách đó.
            Some(there) if there == placement => drop(fence),
            Some(_) => {
                drop(fence);
                let at = self.placement_row(placement).await?.name;
                let owner = self.tenant_row(&tenant.to_string()).await?.slug;
                return Err(errors::left_copy(&row.id.to_string(), &owner, &at));
            }
        }
        let control = self.begin_control().await?;
        self.owner(&control.transaction, &left).await?;
        leftovers_gone(&control.transaction, tenant, placement).await?;
        control.commit().await?;
        tracing::info!(relocation_id = %row.id, tenant_id = %tenant, "what a failed split left at its target deleted");
        Ok(())
    }
}
