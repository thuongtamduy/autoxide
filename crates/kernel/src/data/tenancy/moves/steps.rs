//! Starting, running step by step, leasing, and recording the state of one move.

use super::*;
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
        let updated = control
            .update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Moving.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, at)
            .filter(TenantRow::ID.eq(row.id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Active.as_str().to_owned()))
            .filter(TenantRow::PLACEMENT_ID.eq(row.placement_id))
            .exec()
            .await?;
        if updated != 1 {
            return Err(errors::tenant_move_not_active(TenantStatus::Moving.as_str()));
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
            .filter(
                Condition::any()
                    .add(Column::RunnerUntil.is_null())
                    .add(Column::RunnerUntil.lt(Timestamp::now()))
                    .add(Column::Runner.eq(runner)),
            )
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
            .filter(
                Condition::any()
                    .add(Column::RunnerUntil.is_null())
                    .add(Column::RunnerUntil.lt(at))
                    .add(Column::Runner.eq(runner)),
            )
            .exec(self.control().write())
            .await?;
        let moving = self.find(id).await?;
        if taken.rows_affected == 1 {
            return Ok(Some(moving));
        }
        if UNFINISHED.contains(&moving.state.as_str()) {
            let placements = self.placements().await?;
            let to = placements
                .iter()
                .find(|placement| placement.id == moving.to_placement_id)
                .map_or_else(|| moving.to_placement_id.to_string(), |p| p.name.clone());
            return Err(errors::tenant_move_running(&to));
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

    /// Runs `work`, renewing the lease of move `id` every third of its duration until it finishes.
    /// A failed renewal (e.g. the SQLite control database is busy because of the copy step itself) is only
    /// logged: the other party also needs that write connection to take the lease, so it cannot interleave.
    pub(super) async fn holding<T>(
        &self,
        id: Uuid,
        runner: &str,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let control = self.control().clone();
        let runner = runner.to_owned();
        let renew = move || {
            let (control, runner) = (control.clone(), runner.clone());
            async move {
                let until = Timestamp::now()
                    + SignedDuration::from_secs(
                        <i64 as TryFrom<u64>>::try_from(LEASE.as_secs()).unwrap_or(120),
                    );
                let renewed = Entity::update_many()
                    .col_expr(Column::RunnerUntil, Expr::value(until))
                    .filter(Column::Id.eq(id))
                    .filter(Column::Runner.eq(runner))
                    .exec(control.write())
                    .await;
                if let Err(error) = renewed {
                    tracing::warn!(move_id = %id, error = %error, "cannot extend the tenant move lease");
                }
            }
        };
        renewing(LEASE / 3, renew, work).await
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

/// Runs `work`, calling `renew` every `every` until it ends, or until it is dropped (its job timed out): a lease renewed for work
/// nobody does any more would keep every other party out as long as the process lives.
pub(in crate::data::tenancy) async fn renewing<T, R>(
    every: Duration,
    mut renew: impl FnMut() -> R + Send + 'static,
    work: impl Future<Output = T>,
) -> T
where
    R: Future<Output = ()> + Send,
{
    // `JoinSet` huỷ các task của nó khi bị drop; `JoinHandle` thì không, task chạy tiếp một mình.
    let mut renewals = tokio::task::JoinSet::new();
    // `carry`: gia hạn theo cùng đồng hồ với lượt chạy (đồng hồ của test, `Timestamp::now`).
    renewals.spawn(crate::time::carry(async move {
        let mut ticker = tokio::time::interval(every);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            renew().await;
        }
    }));
    work.await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Việc bị bỏ giữa chừng thì thôi gia hạn: đầu gửi mất cùng task, nên bên nhận thấy hết.
    #[tokio::test]
    async fn viec_bi_bo_thi_thoi_gia_han() {
        let (renewed, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let renew = move || {
            let sent = renewed.send(());
            async move { sent.unwrap() }
        };
        let work = renewing(Duration::from_millis(1), renew, std::future::pending::<()>());
        tokio::select! {
            () = work => unreachable!("the work never ends"),
            first = seen.recv() => assert_eq!(first, Some(())),
        }
        let ended = async { while seen.recv().await.is_some() {} };
        tokio::time::timeout(Duration::from_secs(20), ended).await.unwrap();
    }
}
