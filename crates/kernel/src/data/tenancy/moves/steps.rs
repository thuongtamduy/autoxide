//! Starting, running step by step, leasing, and recording the state of one move.

use super::*;
use crate::tenancy::erasure::{Waiting, unfinished_run};
use crate::tenancy::lease;
use crate::time::Timestamp;
use jiff::SignedDuration;

impl TenantMoves {
    /// Starts moving tenant `tenant` to `to` (the tenant becomes `moving`), or returns the move to `to` that
    /// stopped midway so it can continue. The first blocking reason becomes the error. Copies nothing yet:
    /// call [`run`](Self::run) (CLI); with `enqueue`, a background job runs it (REST / MCP).
    pub async fn start(
        &self,
        actor: Actor,
        tenant: &str,
        to: &str,
        keep_source: bool,
        enqueue: bool,
    ) -> Result<TenantMove, Error> {
        let checked = self.check(tenant, to).await?;
        if let Some(blocker) = checked.blockers.into_iter().next() {
            return Err(blocker);
        }
        if let Some(mut moving) = checked.resume {
            tracing::info!(move_id = %moving.id, tenant_id = %moving.tenant_id, state = %moving.state, "resuming a tenant move");
            if moving.gave_up {
                // Chạy lại lượt đã bỏ cuộc: job mới có đủ lượt thử, xoá cờ.
                Entity::update_many()
                    .col_expr(Column::GaveUp, Expr::value(false))
                    .col_expr(Column::UpdatedAt, Expr::value(Timestamp::now()))
                    .filter(Column::Id.eq(moving.id))
                    .exec(self.control().write())
                    .await?;
                moving.gave_up = false;
            }
            if enqueue {
                self.jobs
                    .enqueue_database(
                        &crate::db::Raw::of(self.control().write()),
                        &MoveTenant { move_id: moving.id },
                        EnqueueOptions::default(),
                    )
                    .await?;
            }
            return self.describe(moving).await;
        }
        let row = checked.tenant;
        let at = Timestamp::now();
        let model = entity::ActiveModel {
            id: Set(Uuid::now_v7()),
            tenant_id: Set(row.id),
            from_placement_id: Set(row.placement_id),
            to_placement_id: Set(checked.to.id),
            keep_source: Set(keep_source),
            state: Set(COPYING.to_owned()),
            tables: Set("[]".to_owned()),
            error: Set(None),
            runner: Set(None),
            runner_until: Set(None),
            moving_since: Set(at),
            requested_by: Set(actor.user_id),
            created_at: Set(at),
            updated_at: Set(at),
            finished_at: Set(None),
            gave_up: Set(false),
        };
        // Khách thành `moving` và lượt dời được ghi cùng lúc (cùng database điều khiển): hai lệnh dời
        // cùng lúc thì điều kiện `status = active` chỉ cho một bên qua.
        let control = self.begin_control().await?;
        let transaction = &control.transaction;
        hold_placement(&control, checked.to.id).await?;
        let updated = control
            .update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Moving.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, at)
            .filter(TenantRow::ID.eq(row.id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Active.as_str().to_owned()))
            .filter(TenantRow::PLACEMENT_ID.eq(row.placement_id))
            // Trong cùng câu ghi: bên đang gieo lại khách hay dọn bản sao của nó phải xong trước.
            .filter(crate::db::Cond::wrap(lease::free(transaction.get_database_backend())?))
            .exec()
            .await?;
        if updated != 1 {
            if lease::is_held(transaction, row.id).await? {
                return Err(errors::tenant_provisioning_busy());
            }
            return Err(errors::tenant_move_not_active(TenantStatus::Moving.as_str()));
        }
        // Câu ghi trên giữ dòng của khách: lượt tách / gộp vừa được lập (nó khoá cùng dòng) đã thấy được ở đây.
        if let Some(run) = unfinished_run(transaction, row.id, Waiting::Counts).await? {
            return Err(crate::tenancy::relocate::errors::in_progress(&run.id().to_string()));
        }
        let moving = model.insert(transaction).await?;
        if enqueue {
            self.jobs
                .enqueue_database(
                    &crate::db::Raw::of(transaction),
                    &MoveTenant { move_id: moving.id },
                    EnqueueOptions::default(),
                )
                .await?;
        }
        control.commit().await?;
        self.registry.invalidate(TenantId::from_uuid(row.id));
        tracing::info!(
            move_id = %moving.id,
            tenant_id = %row.id,
            from = %checked.from.name,
            to = %checked.to.name,
            keep_source,
            "tenant move started; the tenant answers 503 until the copy is done"
        );
        self.describe(moving).await
    }

    /// Runs move `id` to completion (`done` / `aborted`). `runner` identifies who runs it (CLI, job).
    /// On error: the move stops in its current state, the error is written to `error`; calling again continues.
    pub async fn run(&self, id: Uuid, runner: &str) -> Result<TenantMove, Error> {
        loop {
            let moving = self.step(id, runner).await?;
            if !UNFINISHED.contains(&moving.state.as_str()) {
                return Ok(moving);
            }
        }
    }

    /// Performs one step of move `id` (`copying` → `copied` → `switched` → `done`) then returns the move.
    /// An error is written to the move's `error`.
    pub async fn step(&self, id: Uuid, runner: &str) -> Result<TenantMove, Error> {
        let Some(moving) = self.acquire(id, runner).await? else {
            let moving = self.find(id).await?;
            return self.describe(moving).await;
        };
        let advanced = self.holding(id, runner, self.advance(&moving, runner)).await;
        let released = self.release(id, runner).await;
        match advanced {
            Ok(moving) => {
                released?;
                self.describe(moving).await
            }
            Err(error) => {
                let message = describe(&error);
                tracing::warn!(move_id = %id, error = %message, "tenant move stopped");
                let _ = Entity::update_many()
                    .col_expr(Column::Error, Expr::value(message))
                    .col_expr(Column::UpdatedAt, Expr::value(Timestamp::now()))
                    .filter(Column::Id.eq(id))
                    // Bên khác đã nhận lượt: lỗi của bên này không nói gì về lượt đó nữa.
                    .filter(Column::Runner.eq(runner))
                    .exec(self.control().write())
                    .await;
                Err(error)
            }
        }
    }

    /// Marks move `id` as given up by its background job, which runs it as `runner` (its last retry failed), unless
    /// another party holds the move's lease. A failure is only logged: the job's own error is what the queue records.
    pub(super) async fn give_up(&self, id: Uuid, runner: &str) {
        let marked = Entity::update_many()
            .col_expr(Column::GaveUp, Expr::value(true))
            .col_expr(Column::UpdatedAt, Expr::value(Timestamp::now()))
            .filter(Column::Id.eq(id))
            .filter(Column::State.is_in(UNFINISHED))
            .filter(free_for(runner, Timestamp::now(), Column::Runner, Column::RunnerUntil))
            .exec(self.control().write())
            .await;
        match marked {
            Ok(result) if result.rows_affected == 0 => {}
            Ok(_) => {
                tracing::error!(move_id = %id, "tenant move gave up: its job ran out of retries")
            }
            Err(error) => {
                tracing::warn!(move_id = %id, %error, "tenant move not marked as given up")
            }
        }
    }

    pub(super) async fn find(&self, id: Uuid) -> Result<Model, Error> {
        Entity::find_by_id(id)
            .one(self.control().write())
            .await?
            .ok_or_else(|| errors::tenant_move_not_found(&id.to_string()))
    }

    /// Takes the lease of move `id`. `None`: the move has ended. Held by another party:
    /// `tenant_move_running`.
    pub(super) async fn acquire(&self, id: Uuid, runner: &str) -> Result<Option<Model>, Error> {
        let at = Timestamp::now();
        let until = at + SignedDuration::try_from(LEASE).map_err(Error::internal)?;
        // Ai giành được lease là đang chạy tiếp lượt dời: xoá cờ "job đã bỏ cuộc" (lượt thử cuối lỗi thì
        // `give_up` đặt lại sau).
        let taken = Entity::update_many()
            .col_expr(Column::Runner, Expr::value(runner))
            .col_expr(Column::RunnerUntil, Expr::value(until))
            .col_expr(Column::GaveUp, Expr::value(false))
            .filter(Column::Id.eq(id))
            .filter(Column::State.is_in(UNFINISHED))
            .filter(free_for(runner, at, Column::Runner, Column::RunnerUntil))
            .exec(self.control().write())
            .await?;
        let moving = self.find(id).await?;
        if taken.rows_affected == 1 {
            return Ok(Some(moving));
        }
        if UNFINISHED.contains(&moving.state.as_str()) {
            return Err(self.taken_over(&moving).await?);
        }
        Ok(None)
    }

    pub(super) async fn release(&self, id: Uuid, runner: &str) -> Result<(), Error> {
        Entity::update_many()
            .col_expr(Column::RunnerUntil, Expr::value(Option::<Timestamp>::None))
            .filter(Column::Id.eq(id))
            .filter(Column::Runner.eq(runner))
            .exec(self.control().write())
            .await?;
        Ok(())
    }

    /// The statement that extends the lease of `moving` while `runner` is the last that took it.
    fn extension(moving: &Model, runner: &str) -> Result<sea_orm::UpdateMany<Entity>, Error> {
        let until = Timestamp::now() + SignedDuration::try_from(LEASE).map_err(Error::internal)?;
        Ok(Entity::update_many()
            .col_expr(Column::RunnerUntil, Expr::value(until))
            .filter(Column::Id.eq(moving.id))
            .filter(Column::State.eq(moving.state.as_str()))
            .filter(Column::Runner.eq(runner)))
    }

    /// Extends the lease of `moving`; `tenant_move_running` when `runner` is no longer the last that took it.
    pub(super) async fn hold_lease(
        &self,
        moving: &Model,
        runner: &str,
        to: &str,
    ) -> Result<(), Error> {
        let held = Self::extension(moving, runner)?.exec(self.control().write()).await?;
        if held.rows_affected == 1 { Ok(()) } else { Err(errors::tenant_move_running(to)) }
    }

    /// Commits `transaction` (`at_control`: on the control database) only while `runner` holds the move.
    pub(super) async fn commit_held(
        &self,
        transaction: sea_orm::DatabaseTransaction,
        at_control: bool,
        moving: &Model,
        runner: &str,
        to: &str,
    ) -> Result<(), Error> {
        let (held, lost) = (Self::extension(moving, runner)?, errors::tenant_move_running(to));
        commit_held(self.control(), transaction, at_control, runner, held, lost).await
    }

    /// Runs `work`, renewing the lease of move `id` every third of its duration until it finishes (or is dropped).
    pub(super) async fn holding<T>(
        &self,
        id: Uuid,
        runner: &str,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        renewing(LEASE / 3, || self.renew(id, runner), work).await
    }

    /// Extends the lease `runner` has on move `id`; an error once another party took the move. A failure (e.g. the SQLite
    /// control database is busy because of the copy step itself) is only logged: the other party also needs that write
    /// connection to take the lease, so it cannot interleave.
    async fn renew(&self, id: Uuid, runner: &str) -> Result<(), Error> {
        let term = SignedDuration::try_from(LEASE).map_err(Error::internal)?;
        let renewed = Entity::update_many()
            .col_expr(Column::RunnerUntil, Expr::value(Timestamp::now() + term))
            .filter(Column::Id.eq(id))
            .filter(Column::Runner.eq(runner))
            // Lease đã trả thì không gia hạn lại: câu này có thể tới database sau lần trả.
            .filter(Column::RunnerUntil.is_not_null())
            .exec(self.control().write())
            .await;
        match renewed {
            Ok(renewed) if renewed.rows_affected == 1 => {}
            // Không gia hạn được: chỉ mất lượt khi tên trên dòng đã là bên khác (bước vừa kết thúc lượt cũng bỏ hạn).
            Ok(_) => {
                if let Ok(moving) = self.find(id).await
                    && moving.runner.as_deref() != Some(runner)
                {
                    return Err(self.taken_over(&moving).await?);
                }
            }
            Err(error) => {
                tracing::warn!(move_id = %id, error = %error, "cannot extend the tenant move lease");
            }
        }
        Ok(())
    }

    /// Why `moving` cannot be worked on now: another party holds it.
    async fn taken_over(&self, moving: &Model) -> Result<Error, Error> {
        let placements = self.placements().await?;
        let to = placements
            .iter()
            .find(|placement| placement.id == moving.to_placement_id)
            .map_or_else(|| moving.to_placement_id.to_string(), |p| p.name.clone());
        Ok(errors::tenant_move_running(&to))
    }

    pub(super) async fn advance(&self, moving: &Model, runner: &str) -> Result<Model, Error> {
        match moving.state.as_str() {
            COPYING => self.copy(moving, runner).await,
            COPIED => self.switch(moving, runner).await,
            SWITCHED => self.clean(moving, runner).await,
            _ => Ok(moving.clone()),
        }
    }

    pub(super) async fn placement(&self, id: Uuid) -> Result<PlacementRow, Error> {
        plane(self.control())
            .read_latest()
            .find::<PlacementRow>()
            .filter(PlacementRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_placement_not_found(&id.to_string()))
    }

    pub(super) async fn tables(
        &self,
        source: &Database,
        target: &Database,
    ) -> Result<TenantTables, Error> {
        self.setup.prepare_dormant(source, target).await?;
        let (modules, control_plane) = self.setup.tenant_tables()?;
        TenantTables::read(source, target, &modules, &control_plane).await.map_err(transfer)
    }

    /// Records the new state of the move, only when this party still holds the lease and the state is unchanged.
    pub(super) async fn set_state<C: ConnectionTrait>(
        &self,
        connection: &C,
        moving: &Model,
        runner: &str,
        to: &str,
        state: &str,
        tables: Option<&[CopiedTable]>,
    ) -> Result<(), Error> {
        let at = Timestamp::now();
        let mut update = Entity::update_many()
            .col_expr(Column::State, Expr::value(state))
            .col_expr(Column::Error, Expr::value(Option::<String>::None))
            .col_expr(Column::UpdatedAt, Expr::value(at))
            .filter(Column::Id.eq(moving.id))
            .filter(Column::State.eq(moving.state.as_str()))
            .filter(Column::Runner.eq(runner));
        if let Some(tables) = tables {
            let rows: Vec<TenantTableRows> =
                tables.iter().cloned().map(TenantTableRows::from).collect();
            let json = serde_json::to_string(&rows).map_err(Error::internal)?;
            update = update.col_expr(Column::Tables, Expr::value(json));
        }
        if state == DONE || state == ABORTED {
            update = update
                .col_expr(Column::FinishedAt, Expr::value(at))
                .col_expr(Column::RunnerUntil, Expr::value(Option::<Timestamp>::None));
        }
        if update.exec(connection).await?.rows_affected != 1 {
            // Bên này mất lease (giữ quá lâu mà không gia hạn được) và bên khác đã nhận lượt dời.
            return Err(errors::tenant_move_running(to));
        }
        Ok(())
    }
}
