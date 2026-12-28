//! Abort, delete the backup copy, read and describe a move.

use super::files::{Held, delete_files, tenant_prefix};
use super::*;
use crate::tenancy::erasure::{UnfinishedRun, Waiting, lock_placement_of, unfinished_run};
use crate::tenancy::lease;
use crate::tenancy::lease::ANY_STATUS;

impl TenantMoves {
    /// Aborts a move that has not yet changed the placement of tenant `tenant`: deletes the rows already
    /// copied at the target, and the tenant returns to `active` at the old placement. Once the placement has
    /// changed: `tenant_move_not_abortable` (resume instead of aborting).
    pub async fn abort(&self, tenant: &str) -> Result<TenantMove, Error> {
        let row = self.tenant_row(tenant).await?;
        let moving = self
            .unfinished(row.id)
            .await?
            .ok_or_else(|| errors::tenant_move_not_found("unfinished"))?;
        if moving.state == SWITCHED {
            return Err(errors::tenant_move_not_abortable());
        }
        let runner = format!("abort-{}", Uuid::now_v7());
        let Some(moving) = self.acquire(moving.id, &runner).await? else {
            return self.describe(self.find(moving.id).await?).await;
        };
        let aborted = self.holding(moving.id, &runner, self.abort_as(&moving, &runner, None)).await;
        // Huỷ hỏng thì trả lượt ngay: gọi lại không phải đợi hết hạn lease.
        let released = self.release(moving.id, &runner).await;
        let aborted = aborted?;
        released?;
        self.describe(aborted).await
    }

    /// Aborts move `moving`, whose lease `runner` holds; `reason`: why the move ended itself (kept as its `error`).
    pub(super) async fn abort_as(
        &self,
        moving: &Model,
        runner: &str,
        reason: Option<&Error>,
    ) -> Result<Model, Error> {
        let tenant_id = TenantId::from_uuid(moving.tenant_id);
        let (from, to) = (
            self.placement(moving.from_placement_id).await?,
            self.placement(moving.to_placement_id).await?,
        );
        let source = self.database(&from).await?;
        // Đích hỏng hẳn (lý do hay gặp để huỷ): vẫn huỷ được; dòng đã chép còn ở đó thì xoá sau bằng
        // `purge`.
        let cleaned = async {
            let target = self.database(&to).await?;
            let tables = self.tables(&source, &target).await?;
            let at_control = same_database(self.control(), &target).await.map_err(transfer)?;
            let transaction = target.begin_write().await?;
            tables.delete(&transaction, tenant_id, |_| true).await.map_err(transfer)?;
            // Bị treo tới mất lease thì bên khác có thể đã dời xong: khách đang phục vụ bằng chính các dòng này.
            self.commit_held(transaction, at_control, moving, runner, &to.name).await?;
            // File đã chép sang nơi lưu của đích (nếu khác nơi lưu của nguồn).
            if let Some((from_store, to_store)) = self.file_stores(&from, &to).await? {
                let held = Held { moves: self, moving, runner, to: &to.name };
                let prefix = tenant_prefix(moving.tenant_id);
                delete_files(&*to_store, &*from_store, &prefix, &held).await?;
            }
            Ok::<_, Error>(())
        }
        .await;
        match &cleaned {
            Ok(()) => {}
            // Bên khác đã nhận lượt dời: không còn gì để huỷ ở đây.
            Err(error) if error.code() == "tenant_move_running" => {
                return Err(errors::tenant_move_running(&to.name));
            }
            Err(error) => {
                tracing::warn!(move_id = %moving.id, error = %error, "cannot delete the copied rows at the target; purge them later")
            }
        }
        let at = Timestamp::now();
        let control = self.begin_control().await?;
        let transaction = &control.transaction;
        control
            .update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Active.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, at)
            .filter(TenantRow::ID.eq(moving.tenant_id))
            .filter(TenantRow::PLACEMENT_ID.eq(from.id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Moving.as_str().to_owned()))
            .exec()
            .await?;
        // Đích sạch: lượt huỷ trước tới cùng đích không còn để lại gì ở đó.
        if cleaned.is_ok() {
            copy_gone(transaction, moving.tenant_id, to.id).await?;
        }
        self.set_state(transaction, moving, runner, &to.name, ABORTED, None).await?;
        let problems: Vec<String> =
            reason.into_iter().chain(cleaned.as_ref().err()).map(describe).collect();
        if !problems.is_empty() {
            Entity::update_many()
                .col_expr(Column::Error, Expr::value(problems.join("; ")))
                .filter(Column::Id.eq(moving.id))
                .exec(transaction)
                .await?;
        }
        control.commit().await?;
        self.registry.invalidate(tenant_id);
        tracing::info!(move_id = %moving.id, tenant_id = %tenant_id, "tenant move aborted");
        self.find(moving.id).await
    }

    /// Deletes the data copy of tenant `tenant` still at placement `placement` (left by `keep_source` or by
    /// an aborted move whose target could not be deleted). Never deletes the placement the tenant is using; the tenant
    /// cannot be moved until it is over (`tenant_provisioning_busy`). Returns the number of rows deleted per table.
    pub async fn purge(
        &self,
        tenant: &str,
        placement: &str,
    ) -> Result<Vec<TenantTableRows>, Error> {
        let id = self.tenant_row(tenant).await?.id;
        let holder = Uuid::now_v7();
        if !lease::take(self.control().write(), id, holder, &ANY_STATUS).await? {
            return Err(errors::tenant_provisioning_busy());
        }
        let renew = || self.keep_tenant(id, holder);
        let purged = renewing(lease::LEASE / 3, renew, self.purge_as(id, holder, placement)).await;
        if let Err(error) = lease::release(self.control().write(), id, holder).await {
            tracing::warn!(tenant_id = %id, error = %error, "tenant lease not released; it lapses by itself");
        }
        purged
    }

    /// Extends the lease `holder` has on tenant `id`; an error once another party took it. A failure is only logged: the
    /// next one tries again.
    async fn keep_tenant(&self, id: Uuid, holder: Uuid) -> Result<(), Error> {
        match lease::renew(self.control().write(), id, holder, &ANY_STATUS).await {
            Ok(true) => {}
            Ok(false) => return Err(errors::tenant_provisioning_busy()),
            Err(error) => {
                tracing::warn!(tenant_id = %id, error = %error, "cannot extend the tenant lease");
            }
        }
        Ok(())
    }

    async fn purge_as(
        &self,
        id: Uuid,
        holder: Uuid,
        placement: &str,
    ) -> Result<Vec<TenantTableRows>, Error> {
        // Đọc SAU khi giữ lease: từ đây khách không được dời đi, nên nơi nó đang ở còn đúng tới lúc xong.
        let row = self.tenant_row(&id.to_string()).await?;
        let placements = self.placements().await?;
        let copy = placements
            .iter()
            .find(|found| found.name == placement)
            .ok_or_else(|| errors::tenant_placement_not_found(placement))?;
        let held =
            Copy { moves: self, tenant: id, holder, placement: copy, home: row.placement_id };
        held.check(self.control().write()).await?;
        let current = placements
            .iter()
            .find(|found| found.id == row.placement_id)
            .ok_or_else(|| errors::tenant_placement_not_found(&row.placement_id.to_string()))?;
        let live = self.database(current).await?;
        let database = self.database(copy).await?;
        if same_database(&live, &database).await.map_err(transfer)? {
            return Err(errors::tenant_move_same_database(placement));
        }
        let tables = self.tables(&live, &database).await?;
        let tenant_id = TenantId::from_uuid(id);
        let at_control = same_database(self.control(), &database).await.map_err(transfer)?;
        let transaction = database.begin_write().await?;
        // Báo cáo từ số dòng mỗi câu xoá thật sự xoá, không từ một lần đếm trước.
        let deleted = tables.delete(&transaction, tenant_id, |_| true).await.map_err(transfer)?;
        // Bị treo quá hạn lease thì khách có thể đã được dời: kiểm lại khi đã khoá dòng của khách, giữ khoá tới khi commit.
        let fence = Fence::open(self.control(), transaction, at_control).await?;
        held.check(fence.at_control()).await?;
        fence.commit().await?;
        let mut files = 0;
        if let Some((copy_store, live_store)) = self.file_stores(copy, current).await? {
            files = delete_files(&*copy_store, &*live_store, &tenant_prefix(id), &held)
                .await
                .map_err(|error| match error.kind() {
                    // Lời từ chối của `held`, không phải lỗi của nơi lưu.
                    crate::error::ErrorKind::Conflict => error,
                    _ => errors::tenant_move_storage_unavailable(placement, &error.to_string()),
                })?;
        }
        let control = self.begin_control().await?;
        held.check(&control.transaction).await?;
        copy_gone(&control.transaction, id, copy.id).await?;
        control.commit().await?;
        tracing::info!(tenant_id = %id, placement, files, "copy of the tenant's data deleted");
        Ok(deleted.into_iter().map(TenantTableRows::from).filter(|table| table.rows > 0).collect())
    }

    /// Move `id` of tenant `tenant` (ID or slug).
    pub async fn get(&self, tenant: &str, id: Uuid) -> Result<TenantMove, Error> {
        let row = self.tenant_row(tenant).await?;
        let moving = Entity::find_by_id(id)
            .filter(Column::TenantId.eq(row.id))
            .one(self.control().write())
            .await?
            .ok_or_else(|| errors::tenant_move_not_found(&id.to_string()))?;
        self.describe(moving).await
    }

    pub(super) async fn describe(&self, moving: Model) -> Result<TenantMove, Error> {
        let placements = self.placements().await?;
        let name_of = |id: Uuid| {
            placements
                .iter()
                .find(|placement| placement.id == id)
                .map_or_else(|| id.to_string(), |placement| placement.name.clone())
        };
        let tables: Vec<TenantTableRows> =
            serde_json::from_str(&moving.tables).map_err(Error::internal)?;
        Ok(TenantMove {
            id: moving.id,
            tenant_id: moving.tenant_id,
            from: name_of(moving.from_placement_id),
            to: name_of(moving.to_placement_id),
            keep_source: moving.keep_source,
            state: moving.state,
            rows: tables.iter().map(|table| table.rows).sum(),
            tables,
            error: moving.error,
            gave_up: moving.gave_up,
            created_at: moving.created_at,
            updated_at: moving.updated_at,
            finished_at: moving.finished_at,
        })
    }
}

/// Data of a tenant at a placement other than its own, being deleted by the party `holder` of the tenant's lease.
struct Copy<'a> {
    moves: &'a TenantMoves,
    tenant: Uuid,
    holder: Uuid,
    placement: &'a PlacementRow,
    /// The placement the tenant used when the deletion began.
    home: Uuid,
}

impl Copy<'_> {
    /// Refused once the lease went to another party, or the tenant left the placement it was on: the new one may keep its
    /// data or files in the same place as this copy. The row of the tenant stays locked until the end of the transaction of
    /// `control`: a move starts by writing that row.
    //
    // Hỏi cả hai: lease hết hạn mà chưa ai nhận thì vẫn gia hạn được, trong khi khách có thể đã được dời lúc đó.
    async fn check<C: ConnectionTrait>(&self, control: &C) -> Result<(), Error> {
        if !lease::renew(control, self.tenant, self.holder, &ANY_STATUS).await? {
            return Err(errors::tenant_provisioning_busy());
        }
        let current = lock_placement_of(control, self.tenant).await?;
        if current == Some(self.placement.id) {
            return Err(errors::tenant_purge_current(&self.placement.name));
        }
        match unfinished_run(control, self.tenant, Waiting::Counts).await? {
            Some(UnfinishedRun::Move(_)) => Err(errors::tenant_moving()),
            _ if current != Some(self.home) => Err(errors::tenant_moving()),
            // Tách / gộp chỉ ghi ở nơi khách đang dùng.
            Some(UnfinishedRun::Relocation(_)) | None => Ok(()),
        }
    }
}

#[async_trait::async_trait]
impl Holder for Copy<'_> {
    async fn still_held(&self) -> Result<(), Error> {
        self.check(self.moves.control().write()).await
    }
}

/// The copy of `tenant` at `placement` is gone (purged, cleaned by a later move, erased): the earlier moves stop saying a
/// copy is kept there (`keep_source` of a finished move from it, `error` of an aborted move to it) and so do failed
/// splits, so erasing the tenant no longer needs that placement.
pub(crate) async fn copy_gone<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
    placement: Uuid,
) -> Result<(), Error> {
    Entity::update_many()
        .col_expr(Column::KeepSource, Expr::value(false))
        .filter(Column::TenantId.eq(tenant))
        .filter(Column::FromPlacementId.eq(placement))
        .filter(Column::State.eq(DONE))
        .exec(control)
        .await?;
    Entity::update_many()
        .col_expr(Column::Error, Expr::value(Option::<String>::None))
        .filter(Column::TenantId.eq(tenant))
        .filter(Column::ToPlacementId.eq(placement))
        .filter(Column::State.eq(ABORTED))
        .exec(control)
        .await?;
    crate::tenancy::relocate::leftovers_gone(control, tenant, placement).await
}
