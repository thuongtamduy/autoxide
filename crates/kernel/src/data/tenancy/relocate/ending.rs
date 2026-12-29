//! Ending a run that has not switched: the tenants serve again at their old place, as if it had never started. A step
//! that meets a refusal or keeps failing, and the operator's cancel, all end it the same way
//! ([`TenantRelocations::end`]).

use std::time::Duration;

use crate::time::Timestamp;
use sea_orm::sea_query::{Alias, Expr, Query};
use sea_orm::{ColumnTrait, ConnectionTrait as _, DatabaseTransaction, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::lease::Lease;
use super::run::{Drain, TenantRelocations};
use super::start::lock_tenants;
use super::steps::{Failed, RelocationEvent};
use super::store::{self, Column, Entity, Model, Options};
use super::{Policies, RelocationKind, TenantRelocation, errors};
use crate::db::Queries as _;
use crate::error::Error;
use crate::event::Actor;
use crate::job::defer::Deferred;
use crate::security::keys::schema::KEY_TABLES;
use crate::tenancy::admin::TenantRow;
use crate::tenancy::erasure::{lock_placement_of, status_of};
use crate::tenancy::moves::Fence;
use crate::tenancy::{TenantId, TenantStatus};
use crate::transfer::{TenantTables, TransferError, same_database};

/// States of a run that can still be ended: the switch step has not run, the source tenant has all its rows.
const ENDABLE: [&str; 4] = [store::PLANNED, store::FROZEN, store::COPIED, store::VERIFIED];

/// The tenants do not wait longer than this for the copied rows at the target to be deleted.
//
// Dưới trần của móc `gave_up` của job (60 giây) và của một request: quá hạn thì khách vẫn được mở lại.
const UNDO_LIMIT: Duration = Duration::from_secs(20);

/// Added to the error of a run that ended while the database of its source tenant did not answer.
const MARKED: &str = " (the database of the source tenant did not answer: queued work of its turned-off modules may \
                      stay marked failed there; queue it again once the database works)";

/// What failed.
#[derive(Debug, Clone, Copy)]
enum Tried<'a> {
    /// The step that starts in this state.
    Step(&'a str),
    /// The job of the run: it is out of tries.
    Out,
}

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// How long the steps of a run may keep failing while its tenants are out of service, before the run ends.
const FAILS_FOR: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);

impl TenantRelocations {
    /// Cancels run `id` before it switches the tenants: copied rows at the target are deleted, the new tenant of a split
    /// (not open yet) goes, the tenants serve again and the run is `failed` with `tenancy.relocation_cancelled`. For a run
    /// that already failed, deletes what it could not delete at the target then, if anything. Refused
    /// (`tenancy.relocation_not_cancellable`) for a request not started, once the tenants switched, and once a merge has
    /// written its rows into the receiving tenant; refused (`tenancy.relocation_in_progress`) while a step of the run works.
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

    /// The job that ran `id` as `runner` is out of tries (`error`: its last failure): the error is written to the run, which
    /// ends if it can ([`ended_by`](Self::ended_by)). A run another party holds is left to it.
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
        match self.acquire(id, runner).await {
            Ok(Some(_)) => {}
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(relocation_id = %id, error = %error, "relocation not ended after its job gave up");
                return;
            }
        }
        let error =
            Error::internal(format!("the background job of the run is out of tries: {error}"));
        self.note(id, runner, &error).await;
        let ended = self.ended_by(id, runner, error, Tried::Out);
        if let Err(error) = self.holding(id, runner, ended).await {
            tracing::error!(relocation_id = %id, error = %error, "a tenant relocation is not over and its job is out of tries; another job follows");
        }
        if let Err(error) = self.release(id, runner).await {
            tracing::warn!(relocation_id = %id, error = %error, "relocation lease not released");
        }
    }

    /// One step of run `row`; when it fails, the run may end instead of leaving its tenants out of service
    /// ([`ended_by`](Self::ended_by)).
    pub(super) async fn advance_or_end(
        &self,
        row: &Model,
        runner: &str,
        drain: Drain,
    ) -> Result<(), Error> {
        let Err(error) = self.advance(row, runner, drain).await else { return Ok(()) };
        self.ended_by(row.id, runner, error, Tried::Step(&row.state)).await
    }

    /// What failure `error` means for run `id`, held by `runner`: `Ok` once it ended the run, otherwise `error` again and
    /// the run stays where it is. It ends the run when no later try can clear it, when one step of the run has failed for
    /// [`FAILS_FOR`] with its tenants out of service, or when the job is out of tries and none of them told what failed
    /// (each was cut off). Never once the tenants switched or a merge wrote its rows: then the run can only go on.
    //
    // MỘT chỗ quyết "lượt hỏng thì lùi", cho lệnh tay lẫn job.
    async fn ended_by(
        &self,
        id: Uuid,
        runner: &str,
        error: Error,
        tried: Tried<'_>,
    ) -> Result<(), Error> {
        // Hoãn không phải lỗi; mất lượt vào tay bên khác thì lượt là việc của bên đó.
        if errors::is_held(&error) || Deferred::of(&error).is_some() {
            return Err(error);
        }
        let row = self.find(id).await?;
        if !ENDABLE.contains(&row.state.as_str())
            || !(errors::is_lasting(&error) || self.failed_enough(&row, runner, tried).await?)
        {
            return Err(error);
        }
        match self.fail(&row, runner, &error).await {
            Err(kept) if kept.code() == "tenancy.relocation_not_cancellable" => Err(error),
            ended => ended,
        }
    }

    /// Records since when the step `tried` of run `row` fails, unless it did before; whether it has for too long.
    //
    // Theo BƯỚC hỏng, không theo trạng thái sau khi hỏng: bước kiểm hỏng thì lượt về `frozen` để chép lại, và lần hỏng của
    // bước chép đã qua không được tính cho nó. Mỗi bước một mốc, chỉ xoá khi bước kiểm đã qua: hai bước hỏng xen nhau
    // không xoá mốc của nhau, nên lượt vẫn hết giờ.
    async fn failed_enough(
        &self,
        row: &Model,
        runner: &str,
        tried: Tried<'_>,
    ) -> Result<bool, Error> {
        // Khách còn phục vụ: lượt chờ được (tới hạn của bước đóng băng).
        if !store::holds_tenants(&row.state, &row.options)? {
            return Ok(false);
        }
        let mut options = Options::parse(&row.options)?;
        let now = Timestamp::now();
        let long = |since: &Timestamp| *since + FAILS_FOR <= now;
        let step = match tried {
            Tried::Out => {
                return Ok(options.failing.is_empty() || options.failing.values().any(long));
            }
            Tried::Step(step) => step,
        };
        if let Some(since) = options.failing.get(step) {
            return Ok(long(since));
        }
        options.failing.insert(step.to_owned(), now);
        self.save_options(self.control().write(), row, runner, &options).await?;
        Ok(false)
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
        let mut message = crate::tenancy::moves::describe(error);
        let copying = row.state != store::PLANNED;
        // Chắc chắn chưa ghi gì vào khách nhận thì không hỏi database của nó: nó hỏng hẳn thì khách kia vẫn được mở lại.
        let untouched = row.state == store::FROZEN && options.copying == Some(false);
        let receiving = row.target_tenant_id.unwrap_or_default();
        let mut closed = None;
        if copying && kind == RelocationKind::Merge && !untouched {
            let close = async {
                let target = self.target_database(row, kind).await?;
                let closed = super::combine::close(&target, receiving, row.id, &lease).await?;
                Ok::<_, Error>((target, closed))
            };
            // Đích nhận kết nối mà không trả lời: thôi trước khi móc `gave_up` hay request bị cắt.
            let answer = tokio::time::timeout(UNDO_LIMIT, close).await;
            let (target, first) = answer.unwrap_or_else(|_| {
                Err(Error::internal("the database of the receiving tenant does not answer"))
            })?;
            if !first {
                return Err(errors::not_cancellable(&row.id.to_string(), &row.state));
            }
            closed = Some(target);
        }
        // Gỡ dấu TRƯỚC khi lượt thành `failed`: chết giữa chừng thì lần sau vẫn gỡ lại.
        if options.frozen_at.is_some() {
            let unmarked = tokio::time::timeout(UNDO_LIMIT, self.unmark_left_behind(row, &lease));
            let unmarked =
                unmarked.await.unwrap_or_else(|_| Err(Error::internal("that takes too long")));
            // Database của khách nguồn hỏng hẳn không được giữ khách nhận lại theo; mất lượt thì vẫn dừng.
            if let Err(kept) = unmarked {
                if errors::is_held(&kept) {
                    return Err(kept);
                }
                tracing::warn!(relocation_id = %row.id, error = %kept, "work of turned-off modules not put back in the queues of the source tenant");
                message.push_str(MARKED);
            }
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
        if target.is_some() {
            crate::tenancy::admin::lock_tree(&control).await?;
        }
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
            let unopened = control
                .find::<TenantRow>()
                .filter(TenantRow::ID.eq(target))
                .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
                .filter(TenantRow::PLACEMENT_ID.eq(placement));
            // Bản cũ cho lập hai lượt tách cùng một nhánh: khách đó có thể là của lượt kia, đang chép vào nó.
            let another = Entity::find()
                .filter(Column::Id.ne(row.id))
                .filter(Column::TargetTenantId.eq(target))
                .filter(Column::State.is_in(store::UNFINISHED))
                .one(&control.transaction)
                .await?;
            if another.is_none() && unopened.exists().await? {
                super::leftovers::remove_unopened(&control, target).await?;
            }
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
        if let Err(error) = self.record_end(row, actor, &event).await {
            tracing::warn!(relocation_id = %row.id, error = %error, "kernel.relocation_failed not recorded");
        }
        Ok(())
    }

    /// Records `event`, the end of run `row`, at its source tenant, unless that tenant is erased or being erased: nothing is
    /// written where an erasure has deleted everything.
    async fn record_end(&self, row: &Model, actor: Actor, event: &Failed) -> Result<(), Error> {
        let source = row.source_tenant_id;
        let context = self.registry.tenant(TenantId::from_uuid(source)).await?;
        let at_control =
            same_database(self.control(), context.database()).await.map_err(transfer)?;
        let transaction = context.database().begin_write().await?;
        let subject = Some(format!("kernel.relocation:{}", row.id));
        let connection = crate::db::Raw::of(&transaction);
        self.outbox.record(&connection, &context, actor, subject, event).await?;
        // Khoá dòng khách tới khi event commit xong: lần xoá hẳn nhận lease bằng cách ghi dòng đó, nên nó hoặc đã giữ lease
        // (thấy ở đây), hoặc xoá sau và xoá cả event này.
        let fence = Fence::open(self.control(), transaction, at_control).await?;
        let control = fence.at_control();
        let at = lock_placement_of(control, source).await?;
        let status = status_of(control, source).await?.unwrap_or_default();
        let erased = status == TenantStatus::Deleted.as_str()
            || status != TenantStatus::Active.as_str()
                && crate::tenancy::lease::is_held(control, source).await?;
        if erased || at != Some(context.placement().as_uuid()) {
            return Err(Error::internal("the source tenant is being erased, or moved elsewhere"));
        }
        fence.commit().await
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
