//! Ending a run that has not switched: the tenants serve again at their old place, as if it had never started. A step
//! that meets a refusal, the background job once it is out of tries, and the operator's cancel all end it the same way
//! ([`TenantRelocations::end`]).

use std::time::Duration;

use crate::time::Timestamp;
use sea_orm::sea_query::{Alias, Expr, Query};
use sea_orm::{ColumnTrait, ConnectionTrait as _, DatabaseTransaction, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::lease::Lease;
use super::run::TenantRelocations;
use super::start::lock_tenants;
use super::steps::{Failed, RelocationEvent};
use super::store::{self, Column, Entity, Model, Options};
use super::{Policies, RelocationKind, TenantRelocation, errors};
use crate::error::{Error, ErrorKind};
use crate::event::Actor;
use crate::security::keys::schema::KEY_TABLES;
use crate::tenancy::admin::TenantRow;
use crate::tenancy::{TenantId, TenantStatus};
use crate::transfer::{TenantTables, TransferError, same_database};

/// States of a run that can still be ended: the switch step has not run, the source tenant has all its rows.
const ENDABLE: [&str; 4] = [store::PLANNED, store::FROZEN, store::COPIED, store::VERIFIED];

/// The tenants do not wait longer than this for the copied rows at the target to be deleted.
//
// Dưới trần của móc `gave_up` của job (60 giây) và của một request: quá hạn thì khách vẫn được mở lại.
const UNDO_LIMIT: Duration = Duration::from_secs(20);

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// Whether running the step again cannot clear `error`: a rule refuses the run (a unit that is gone, a tree too deep, a
/// slug taken), as opposed to a database out of reach, a lease held by another party, a schema about to be migrated or a
/// copy to compare again.
fn is_refusal(error: &Error) -> bool {
    let kind = matches!(
        error.kind(),
        ErrorKind::Conflict | ErrorKind::Validation | ErrorKind::NotFound | ErrorKind::Forbidden
    );
    let passing = [
        "tenancy.relocation_in_progress",
        "tenancy.relocation_schema_differs",
        "tenancy.relocation_count_mismatch",
        "tenancy.relocation_files_missing",
        "tenant_placement_behind",
    ];
    kind && !passing.contains(&error.code())
}

impl TenantRelocations {
    /// Cancels run `id` before it switches the tenants: copied rows at the target are deleted, the new tenant of a split
    /// (not open yet) goes, the tenants serve again and the run is `failed` with `tenancy.relocation_cancelled`. For a run
    /// that already failed, deletes what it could not delete at the target then, if anything. Refused (`tenancy.relocation_not_cancellable`) for a request not started,
    /// once the tenants switched, and once a merge has written its rows into the receiving tenant; refused
    /// (`tenancy.relocation_in_progress`) while a step of the run works.
    pub async fn cancel(&self, actor: Actor, id: Uuid) -> Result<TenantRelocation, Error> {
        let runner = format!("cancel-{}", Uuid::now_v7());
        let found = self.find(id).await?;
        if found.state == store::FAILED {
            self.delete_leftovers(&found, &runner).await?;
            return self.get(id).await;
        }
        if !ENDABLE.contains(&found.state.as_str()) {
            return Err(errors::not_cancellable(&id.to_string(), &found.state));
        }
        let Some(row) = self.acquire(id, &runner).await? else {
            return self.get(id).await;
        };
        // Bước đang chạy lúc đọc ở trên có thể vừa chuyển trạng thái: quyết theo dòng đọc sau khi giữ lease.
        let ended = if ENDABLE.contains(&row.state.as_str()) {
            let cancelled = errors::cancelled();
            let end = self.end(&row, &runner, &cancelled, actor);
            self.holding(id, &runner, end).await
        } else {
            Err(errors::not_cancellable(&id.to_string(), &row.state))
        };
        let released = self.release(id, &runner).await;
        ended?;
        released?;
        self.get(id).await
    }

    /// The job that ran `id` as `runner` is out of tries (`error`: its last failure): the error is written to the run,
    /// and a run that has not switched ends, so the tenants serve again. Past that point it stays as it is, to be
    /// resumed. A run another party holds is left to it.
    pub(super) async fn give_up(&self, id: Uuid, runner: &str, error: &str) {
        // Móc này có thể chạy (lại) sau khi người vận hành đã tự chạy tiếp lượt: lease của họ được trả giữa hai bước.
        if let Ok(row) = self.find(id).await
            && crate::tenancy::moves::left_to_another(
                row.runner.as_deref(),
                row.runner_until,
                runner,
            )
        {
            tracing::warn!(relocation_id = %id, state = %row.state, "relocation not ended after its job gave up: another party went on with it");
            return;
        }
        let row = match self.acquire(id, runner).await {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(relocation_id = %id, error = %error, "relocation not ended after its job gave up");
                return;
            }
        };
        let error =
            Error::internal(format!("the background job of the run is out of tries: {error}"));
        self.note(id, runner, &error).await;
        if ENDABLE.contains(&row.state.as_str()) {
            let actor = row.created_by.map_or_else(Actor::system, Actor::user);
            let end = self.end(&row, runner, &error, actor);
            if let Err(kept) = self.holding(id, runner, end).await {
                tracing::error!(relocation_id = %id, state = %row.state, error = %kept, "tenant relocation gave up and could not be ended: resume or cancel it");
            }
        } else {
            tracing::error!(relocation_id = %id, state = %row.state, "tenant relocation gave up after the switch: resume it to clean the source");
        }
        if let Err(error) = self.release(id, runner).await {
            tracing::warn!(relocation_id = %id, error = %error, "relocation lease not released");
        }
    }

    /// Writes `error` to run `id` while `runner` is the last party that took it. A failure is only logged.
    pub(super) async fn note(&self, id: Uuid, runner: &str, error: &Error) {
        let written = Entity::update_many()
            .col_expr(Column::Error, Expr::value(crate::tenancy::moves::describe(error)))
            .col_expr(Column::UpdatedAt, Expr::value(Timestamp::now()))
            .filter(Column::Id.eq(id))
            .filter(Column::Runner.eq(runner))
            .exec(self.control().write())
            .await;
        if let Err(error) = written {
            tracing::warn!(relocation_id = %id, error = %error, "relocation error not written to its run");
        }
    }

    /// `outcome` of a step before the switch; a refusal no later try can clear ends the run instead of leaving the
    /// tenants frozen, unless a merge has already written its rows.
    pub(super) async fn or_end(
        &self,
        row: &Model,
        runner: &str,
        outcome: Result<(), Error>,
    ) -> Result<(), Error> {
        let Err(error) = outcome else { return Ok(()) };
        if !is_refusal(&error) {
            return Err(error);
        }
        match self.fail(row, runner, &error).await {
            Err(kept) if kept.code() == "tenancy.relocation_not_cancellable" => Err(error),
            ended => ended,
        }
    }

    /// [`end`](Self::end) for a step of the run itself.
    pub(super) async fn fail(&self, row: &Model, runner: &str, error: &Error) -> Result<(), Error> {
        let actor = row.created_by.map_or_else(Actor::system, Actor::user);
        self.end(row, runner, error, actor).await
    }

    /// Ends run `row` (held by `runner`, before the switch) as `failed` because of `error`: what it wrote at the target
    /// goes, and the tenants it froze serve again. Safe to repeat until the run is `failed`. Refused
    /// (`tenancy.relocation_not_cancellable`) once a merge has written its rows into the receiving tenant: they cannot
    /// be told apart from that tenant's own any more.
    async fn end(
        &self,
        row: &Model,
        runner: &str,
        error: &Error,
        actor: Actor,
    ) -> Result<(), Error> {
        // Chỉ bên còn giữ lease được làm: bên chạy cũ đã mất lease mà gỡ dấu hay xoá dòng ở đích thì phá việc của bên
        // đang chạy tiếp.
        self.lease(row, runner).hold().await?;
        // `row` đọc lúc bắt đầu bước; lúc đóng băng ghi vào `options` sau đó.
        let mut row = self.find(row.id).await?;
        let kind = Self::kind_of(&row)?;
        // Lùi trạng thái TRƯỚC khi xoá dòng ở đích, và commit: chết giữa chừng thì bên chạy tiếp chép lại từ đầu, không
        // chuyển khách sang một đích đã trống rồi dọn nguồn.
        if kind == RelocationKind::Split
            && [store::COPIED, store::VERIFIED].contains(&row.state.as_str())
        {
            self.set_state(self.control().write(), &row, runner, store::FROZEN, Ok).await?;
            row = self.find(row.id).await?;
        }
        let row = &row;
        let lease = self.lease(row, runner);
        let mut options = Options::parse(&row.options)?;
        let message = crate::tenancy::moves::describe(error);
        let copying = row.state != store::PLANNED;
        let receiving = row.target_tenant_id.unwrap_or_default();
        let mut closed = None;
        if copying && kind == RelocationKind::Merge {
            let target = self.target_database(row, kind).await?;
            if !super::combine::close(&target, receiving, row.id, &lease).await? {
                return Err(errors::not_cancellable(&row.id.to_string(), &row.state));
            }
            closed = Some(target);
        }
        // Gỡ dấu TRƯỚC khi lượt thành `failed`: chết giữa chừng thì lần sau vẫn gỡ lại.
        if options.frozen_at.is_some() {
            self.unmark_left_behind(row, &lease).await?;
        }
        if copying && kind == RelocationKind::Split {
            // Đích hỏng hẳn (lý do hay gặp để huỷ): khách nguồn vẫn được mở lại, lỗi nêu chỗ còn bản chép dở.
            let undone = match tokio::time::timeout(UNDO_LIMIT, self.undo_copy(row, &lease)).await {
                Ok(undone) => undone,
                Err(_) => Err(Error::internal("deleting them takes too long")),
            };
            if let Err(left) = undone {
                tracing::warn!(relocation_id = %row.id, error = %left, "cannot delete the copied rows at the target");
                options.left = Some(crate::tenancy::moves::describe(&left));
            }
        }
        let ids = Self::frozen_tenants(row, kind);
        let target = row.target_tenant_id.filter(|_| kind == RelocationKind::Split);
        let control = self.begin_control().await?;
        let locked: Vec<Uuid> = ids.iter().copied().chain(target).collect();
        lock_tenants(&control, &locked).await?;
        // Lượt chưa đóng băng khách nào (không giành được chúng) thì không đụng trạng thái: chúng đang do việc khác giữ.
        if options.frozen_at.is_some() {
            self.set_status(
                &control,
                &ids,
                &[TenantStatus::Maintenance, TenantStatus::Moving],
                TenantStatus::Active,
            )
            .await?;
        }
        if let (Some(target), Some(placement)) = (target, row.placement_id) {
            // Khách mới chưa từng mở: trả lại ID và slug của nó.
            control
                .delete::<TenantRow>()
                .filter(TenantRow::ID.eq(target))
                .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
                .filter(TenantRow::PLACEMENT_ID.eq(placement))
                .exec()
                .await?;
        }
        let json = options.json()?;
        self.set_state(&control.transaction, row, runner, store::FAILED, |query| {
            Ok(query
                .col_expr(Column::Error, Expr::value(message.clone()))
                .col_expr(Column::Options, Expr::value(json)))
        })
        .await?;
        control.commit().await?;
        if let Some(target) = closed
            && let Err(error) = super::combine::forget(&target, receiving, row.id).await
        {
            tracing::warn!(relocation_id = %row.id, error = %error, "mark of the ended merge not deleted");
        }
        for id in locked {
            self.registry.invalidate(TenantId::from_uuid(id));
        }
        tracing::warn!(relocation_id = %row.id, error = %message, "tenant relocation ended before the switch; the tenants work again");
        // Lượt đã kết thúc: event không ghi được thì chỉ báo, không coi việc kết thúc là hỏng.
        let event = Failed::of(RelocationEvent::of(row, kind, &options));
        if let Err(error) = self.record(row.source_tenant_id, actor, row.id, &event).await {
            tracing::warn!(relocation_id = %row.id, error = %error, "kernel.relocation_failed not recorded");
        }
        Ok(())
    }

    fn kind_of(row: &Model) -> Result<RelocationKind, Error> {
        RelocationKind::parse(&row.kind).ok_or_else(|| {
            Error::internal(format!("relocation {} has kind `{}`", row.id, row.kind))
        })
    }

    /// The database the copy step writes to: the placement chosen for the new tenant of a split, the one the receiving
    /// tenant of a merge is on (as the copy step finds it).
    async fn target_database(
        &self,
        row: &Model,
        kind: RelocationKind,
    ) -> Result<crate::database::Database, Error> {
        let placement = match kind {
            RelocationKind::Split => row.placement_id.unwrap_or_default(),
            RelocationKind::Merge => {
                let id = row.target_tenant_id.unwrap_or_default();
                self.tenant_row(&id.to_string()).await?.placement_id
            }
        };
        let placement = self.placement_row(placement).await?;
        self.database(&placement).await
    }

    /// Work of turned-off modules this run marked failed in the queues of the source tenant waits again for its module.
    async fn unmark_left_behind(&self, row: &Model, lease: &Lease) -> Result<(), Error> {
        let source = self.tenant_row(&row.source_tenant_id.to_string()).await?;
        let placement = self.placement_row(source.placement_id).await?;
        let source = self.database(&placement).await?;
        let tables = self.tables(&source, &source, false).await?;
        let note = super::policy::left_behind_note(row.id);
        let tenant = TenantId::from_uuid(row.source_tenant_id);
        let at_control = lease.at_control(&source).await?;
        let transaction = source.begin_write().await?;
        for (table, _) in tables.queues() {
            let update = Query::update()
                .table(Alias::new(table))
                .value(Alias::new("failed_at"), Option::<Timestamp>::None)
                .value(Alias::new("last_error"), Option::<String>::None)
                .cond_where(Policies::marked_by(tenant, &note))
                .to_owned();
            transaction.execute(&update).await?;
        }
        lease.commit(transaction, at_control).await
    }

    /// Deletes what the copy step of a split wrote for the new tenant: its rows (except its keys, which another run
    /// takes over) and its files.
    async fn undo_copy(&self, row: &Model, lease: &Lease) -> Result<(), Error> {
        let (Some(tenant), Some(placement)) = (row.target_tenant_id, row.placement_id) else {
            return Ok(());
        };
        let (transaction, at_control) = self.delete_copied(row).await?;
        // Bị treo tới mất lease thì bên khác có thể đã chạy lượt tới xong: khách mới đang phục vụ bằng chính các dòng này.
        lease.commit(transaction, at_control).await?;
        crate::tenancy::erasure::delete_tenant_files(
            &self.registry,
            tenant,
            placement,
            &Default::default(),
            Some(lease),
        )
        .await?;
        Ok(())
    }

    /// Deletes the rows of the new tenant of split `row` at its target, in a transaction left open; also whether that is on
    /// the control database.
    pub(super) async fn delete_copied(
        &self,
        row: &Model,
    ) -> Result<(DatabaseTransaction, bool), Error> {
        let tenant = TenantId::from_uuid(row.target_tenant_id.unwrap_or_default());
        let target = self.target_database(row, RelocationKind::Split).await?;
        let (modules, control_plane) = self.setup.tenant_tables()?;
        let tables = TenantTables::read(&target, &target, &modules, &control_plane)
            .await
            .map_err(transfer)?;
        let at_control = same_database(self.control(), &target).await.map_err(transfer)?;
        let transaction = target.begin_write().await?;
        tables
            .delete(&transaction, tenant, |table| !KEY_TABLES.contains(&table))
            .await
            .map_err(transfer)?;
        Ok((transaction, at_control))
    }
}
