//! The freeze step of a split / merge: the tenants stop serving, their queues drain, every server sees the freeze.

use super::*;
use crate::job::defer::Deferred;
use crate::time::Timestamp;

/// How long an answer of the modules ([`super::super::RelocationCheck::before_freeze`]) holds for a run that has not frozen its tenants.
const SETTLED_FOR: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);
/// How long the job of a run that cannot start yet is put off.
const HELD_FOR: std::time::Duration = std::time::Duration::from_secs(300);
/// How long after it was planned a run may still wait for what holds it up.
const WAITS_FOR: jiff::SignedDuration = jiff::SignedDuration::from_hours(24);

/// The run cannot freeze its tenants yet: a module cannot do what has to come first (another tenant is being moved, a database does not
/// answer), or one of the tenants is suspended or being moved. Nothing was frozen, so the job of the run is put off instead of failing: it goes on by
/// itself once it can.
#[derive(Debug)]
struct Held {
    why: String,
    until: Deferred,
}

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for Held {
    // Worker tìm `Deferred` trong chuỗi nguyên nhân (`Deferred::of`); mã và câu lỗi vẫn là của module, cho người chạy tay.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.until)
    }
}

/// Why a run does not freeze its tenants now.
enum NotNow {
    /// It may later.
    Held(Error),
    /// It never can: what it needs is gone.
    Never(Error),
}

impl From<Error> for NotNow {
    fn from(error: Error) -> Self {
        NotNow::Held(error)
    }
}

fn held(row: &Model, error: Error) -> Error {
    tracing::warn!(relocation_id = %row.id, code = error.code(), %error, "a tenant split or merge cannot start yet");
    put_off(error)
}

/// `error`, for which the job of a run is put off instead of failing.
pub(in crate::data::tenancy::relocate) fn put_off(error: Error) -> Error {
    let why =
        std::error::Error::source(&error).map_or_else(|| error.to_string(), ToString::to_string);
    error.with_source(Held { why, until: Deferred::by(HELD_FOR) })
}

impl TenantRelocations {
    /// `planned` → `frozen`: the tenant becomes `maintenance` (requests get 503, workers keep running), waits
    /// for the due outbox / jobs of the tenant (of a merge: of both) to finish, then `moving` (workers and the dispatcher stop the
    /// tenant's work), then waits for other servers to notice and for work in progress to finish.
    pub(in crate::data::tenancy::relocate) async fn freeze(
        &self,
        row: &Model,
        runner: &str,
    ) -> Result<(), Error> {
        let spec = Self::spec_of(row)?;
        let mut options = spec.options.clone();
        let ids = Self::frozen_tenants(row, spec.kind);
        let actor = row.created_by.map_or_else(Actor::system, Actor::user);
        if options.frozen_at.is_none() {
            // Chờ mãi thì khách không lập được lượt khác, và lượt tự chạy vào một lúc không ai còn nhớ tới nó. Module vừa trả lời thì không phải chờ: việc của nó
            // ở một khách lớn có thể mất hơn một ngày.
            let now = Timestamp::now();
            let answered = options.settled_at.is_some_and(|at| at + SETTLED_FOR >= now);
            if row.created_at + WAITS_FOR < now && !answered {
                let reason = row.error.as_deref().unwrap_or("nothing carried it on");
                return self.refuse(row, runner, spec.kind, errors::expired(reason)).await;
            }
            match self.settled(row, &spec, &options).await {
                Ok(false) => {}
                // Có việc thì dừng bước ở đây (lượt vẫn `planned`), để bên chạy từng bước trong một tiến trình (test) giao nó trước khi vòng rút hàng đợi bên dưới chờ.
                Ok(true) => {
                    options.settled_at = Some(Timestamp::now());
                    let control = self.begin_control().await?;
                    Entity::update_options(&control.transaction, row, runner, &options).await?;
                    return control.commit().await;
                }
                Err(NotNow::Held(error)) => return Err(held(row, error)),
                Err(NotNow::Never(error)) => {
                    return self.refuse(row, runner, spec.kind, error).await;
                }
            }
            let control = self.begin_control().await?;
            let changed = self
                .set_status(&control, &ids, &[TenantStatus::Active], TenantStatus::Maintenance)
                .await?;
            if changed != ids.len() as u64 {
                // Vừa đổi trạng thái, sau lần xem ở trên.
                let error = errors::not_active(&row.source_tenant_id.to_string(), "not active");
                return Err(held(row, error));
            }
            options.frozen_at = Some(Timestamp::now());
            Entity::update_options(&control.transaction, row, runner, &options).await?;
            control.commit().await?;
        }
        let mut prepared = self.prepare(&spec, Stage::Frozen(row)).await?;
        // Điều lượt cần vừa mất giữa lần kiểm khi khách còn phục vụ và lúc đóng băng. Trước khi mở hai database: khách vừa dời tới đúng database đích thì
        // không có hai database để mở.
        if let Some(blocker) = prepared.take_lasting_blocker() {
            let source = self.registry.tenant(TenantId::from_uuid(row.source_tenant_id)).await?;
            let source = source.database();
            let tables = self.tables(source, source, false).await?;
            return self.fail(row, runner, &spec.kind, (&tables, source), blocker).await;
        }
        let (source, _) = databases(&prepared)?;
        let tables = self.tables(&source, &source, true).await?;
        let started = options.frozen_at.unwrap_or_else(Timestamp::now);
        let policies = self.setup.policies()?;
        // Module vừa đổi (bản mới triển khai giữa kế hoạch và bước này) thêm bảng mà không khai: dừng trước khi chép gì.
        let refusals = self.declaration_refusals(&policies, &tables, &source).await?;
        if let Some(refusal) = refusals.into_iter().next() {
            return self.fail(row, runner, &spec.kind, (&tables, &source), refusal).await;
        }
        let source_tenant = TenantId::from_uuid(row.source_tenant_id);
        // Các khách phải hết việc trước khi chép. Lượt gộp: cả khách nhận. Event chờ giao ở đó nói về dữ liệu của riêng nó lúc event
        // được ghi; giao sau khi gộp thì bên nghe áp nó lên dữ liệu vừa sang (tài khoản đã xoá ở khách nhận mà người đó còn tài khoản
        // ở khách bị gộp: file riêng của họ bị xoá theo).
        let mut queues = vec![(tables.clone(), source.clone(), source_tenant)];
        if spec.kind == RelocationKind::Merge {
            let (_, target) = databases(&prepared)?;
            // Chỉ đọc: bước này chưa đưa bảng của module tắt ở đích về cùng migration.
            let at_target = self.tables(&target, &target, false).await?;
            queues.push((at_target, target, TenantId::from_uuid(prepared.target_id)));
        }
        let waited =
            || std::time::Duration::try_from(Timestamp::now() - started).unwrap_or_default();
        loop {
            // Rút hàng đợi khi khách `maintenance` (worker, bộ phát vẫn chạy việc của nó): vòng sau lần kiểm cuối còn việc,
            // hay chạy lại sau khi tiến trình chết lúc khách đã `moving`.
            let control = self.begin_control().await?;
            self.set_status(&control, &ids, &[TenantStatus::Moving], TenantStatus::Maintenance)
                .await?;
            control.commit().await?;
            loop {
                let waiting = pending_work(&queues, &policies).await?;
                if waiting == 0 {
                    break;
                }
                if waited() > self.drain {
                    let error = errors::drain_timeout(waiting);
                    return self.fail(row, runner, &spec.kind, (&tables, &source), error).await;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let control = self.begin_control().await?;
            self.set_status(
                &control,
                &ids,
                &[TenantStatus::Maintenance, TenantStatus::Moving],
                TenantStatus::Moving,
            )
            .await?;
            control.commit().await?;
            tokio::time::sleep(self.settle()).await;
            // Việc đã nhận trước lúc `moving` (worker còn giữ) ghi được tới khi xong.
            for (tables, database, tenant) in &queues {
                let wait = crate::tenancy::moves::CLAIM_WAIT;
                crate::tenancy::moves::wait_claims(database, tables, *tenant, wait).await?;
            }
            // Kiểm hàng đợi LẦN NỮA sau khi mọi máy chủ đã thấy `moving`: giữa lần kiểm trên và lúc đó, việc không thuộc
            // khách (job của database điều khiển, máy chủ còn giữ trạng thái cũ trong cache) có thể đã ghi thêm việc
            // cho khách, hay một job hẹn giờ vừa tới hạn. Còn việc thì trả khách về `maintenance` (worker chạy
            // lại việc của khách) và chờ tiếp — không chép khi hàng đợi chưa rỗng.
            let late = pending_work(&queues, &policies).await?;
            if late == 0 {
                break;
            }
            tracing::warn!(relocation_id = %row.id, late, "work for the tenant arrived after its queues drained; draining again");
            if waited() > self.drain {
                let error = errors::drain_timeout(late);
                return self.fail(row, runner, &spec.kind, (&tables, &source), error).await;
            }
        }
        // Kiểm của module (trần của khách nhận…) lần cuối, khi các khách đã thôi nhận ghi: từ chối thì dừng lượt trước khi
        // chép gì, các khách phục vụ lại. Lúc lập kế hoạch đã kiểm, nhưng khách nhận của lượt gộp còn ghi được tới lúc đóng
        // băng.
        // Ánh xạ của lượt gộp (`merge_remap`) hỏi lại ở đây như kiểm của module: dòng đích bị xoá sau kế hoạch thì dừng.
        // Câu trả lời lưu vào lượt: bước chép và kiểm dùng đúng bản đồ này. Xung đột (unique, tham chiếu) của lượt gộp
        // tính lại: khách nhận ghi được tới lúc đóng băng, dòng nó ghi sau kế hoạch có thể trùng dòng sắp sang — bước
        // chép sẽ bỏ dòng đó và bước kiểm không bao giờ qua.
        let merge = spec.kind == RelocationKind::Merge;
        if policies.has_checks(spec.kind) || merge {
            let (from, target) = databases(&prepared)?;
            // Chỉ đọc (như kế hoạch): bước này chưa đưa bảng của module tắt ở đích về cùng migration.
            let (both, resolution, mut context) =
                self.resolve(row.id, &prepared, (&from, &target), false, None).await?;
            let mut resolved = resolution.resolved;
            // Ánh xạ bị từ chối (dòng đích thiếu, sai hợp đồng): dừng lượt. Không hỏi được (database…): lỗi, chạy lại bước.
            let retained = self.setup.retained()?;
            match policies.apply_remaps(&both, &mut resolved, &mut context, None, &retained).await {
                Err(refusal) if super::super::remap::is_refusal(&refusal) => {
                    return self.fail(row, runner, &spec.kind, (&tables, &source), refusal).await;
                }
                other => other?,
            }
            if let Err(error) =
                policies.apply_narrowing(&both, &mut resolved, &mut context, &retained).await
            {
                return self.fail(row, runner, &spec.kind, (&tables, &source), error).await;
            }
            // Lỗi của chính check cũng dừng lượt, như `narrow`: không giữ các khách đóng băng chờ sửa module.
            let refusal = match policies.refusals(&context).await {
                Ok(refusals) => refusals.into_iter().next(),
                Err(error) => Some(error),
            };
            if let Some(refusal) = refusal {
                return self.fail(row, runner, &spec.kind, (&tables, &source), refusal).await;
            }
            if merge {
                let conflicts =
                    super::super::plan::conflicts(&both, &resolved, &context, &retained).await?;
                if !conflicts.is_empty() {
                    let at: Vec<&str> =
                        conflicts.iter().map(|conflict| conflict.table.as_str()).collect();
                    tracing::warn!(relocation_id = %row.id, tables = ?at, "conflicts appeared after the plan; the merge stops");
                    let error = errors::conflict_after_plan(conflicts.len());
                    return self.fail(row, runner, &spec.kind, (&tables, &source), error).await;
                }
                options.occupied = Some(super::super::combine::occupied_in(&resolved));
            }
            if policies.has_remaps(spec.kind) {
                options.remaps = Some(context.remaps().answers());
            }
        }
        // Việc của module tắt không bao giờ chạy (job cũ, event chưa giao): đánh dấu thất bại kèm lý do
        // (dead-letter queue) thay vì để nó chạy sau này dưới khách nguồn, khi dữ liệu của nó đã đi. Làm SAU kiểm của
        // module: lượt bị từ chối thì không để lại gì, việc đó vẫn chờ module bật lại. Lý do ghi ID lượt: tiến trình chết
        // sau lúc đánh dấu mà lần chạy lại bị từ chối thì `fail` gỡ đúng dấu của lượt này.
        let note = super::super::policy::left_behind_note(row.id);
        for (table, kind) in tables.queues() {
            if let Some(condition) = policies.left_behind(table, kind, source_tenant) {
                let update = sea_orm::sea_query::Query::update()
                    .table(sea_orm::sea_query::Alias::new(table))
                    .value(sea_orm::sea_query::Alias::new("failed_at"), Timestamp::now())
                    .value(sea_orm::sea_query::Alias::new("last_error"), note.as_str())
                    .cond_where(condition)
                    .to_owned();
                sea_orm::ConnectionTrait::execute(source.write(), &update).await?;
            }
        }
        // Ghi SAU khi hàng đợi đã rỗng lần cuối (event này không phải chờ chính nó): giao khi khách mở lại.
        let event = Started(RelocationEvent::of(row, spec.kind, &options));
        self.record(row.source_tenant_id, actor, row.id, &event).await?;
        // Bản đồ của `merge_remap` ghi cùng lần chuyển trạng thái, khi bên này còn giữ lease: bên chạy cũ đã mất lease
        // không ghi đè được bản đồ bên đang chạy đã dùng để chép.
        let json = options.json()?;
        self.set_state(self.control().write(), row, runner, store::FROZEN, |query| {
            Ok(query.col_expr(Column::Options, Expr::value(json)))
        })
        .await
    }

    /// Checks run `row`, whose tenants are still served, and has the modules do what comes first. `true`: they had work, now under way.
    async fn settled(&self, row: &Model, spec: &Spec, options: &Options) -> Result<bool, NotNow> {
        let mut prepared = match self.prepare(spec, Stage::Planned(row)).await {
            Ok(prepared) => prepared,
            Err(error) if error.kind() == crate::error::ErrorKind::NotFound => {
                return Err(NotNow::Never(error));
            }
            Err(error) => return Err(error.into()),
        };
        if let Some(blocker) = prepared.take_lasting_blocker() {
            return Err(NotNow::Never(blocker));
        }
        if let Some(blocker) = prepared.blockers.into_iter().next() {
            return Err(blocker.into());
        }
        // Lần hỏi đã cũ (tiến trình chết, lượt nằm lại vài giờ) thì hỏi lại.
        let now = Timestamp::now();
        if options.settled_at.is_some_and(|at| at + SETTLED_FOR >= now) {
            return Ok(false);
        }
        let policies = self.setup.policies()?;
        let mut found = false;
        for id in Self::frozen_tenants(row, spec.kind) {
            let tenant = self.registry.tenant(TenantId::from_uuid(id)).await?;
            found |= policies.before_freeze(&tenant).await?;
        }
        Ok(found)
    }

    /// Ends the run before it froze anything: its tenants never stopped serving, and whatever state they are in is not its doing.
    async fn refuse(
        &self,
        row: &Model,
        runner: &str,
        kind: RelocationKind,
        error: Error,
    ) -> Result<(), Error> {
        let message = crate::tenancy::moves::describe(&error);
        self.set_state(self.control().write(), row, runner, store::FAILED, |query| {
            Ok(query.col_expr(Column::Error, Expr::value(message.clone())))
        })
        .await?;
        tracing::warn!(relocation_id = %row.id, error = %message, "a tenant split or merge was given up before it started");
        // Khách nguồn đã bị xoá hẳn: không ghi gì vào chỗ đã dọn.
        let source = TenantId::from_uuid(row.source_tenant_id);
        if self.registry.erased_tenants(&[source]).await?.contains(&source) {
            return Ok(());
        }
        let actor = row.created_by.map_or_else(Actor::system, Actor::user);
        let event = Failed(RelocationEvent::of(row, kind, &Options::parse(&row.options)?));
        if let Err(error) = self.record(row.source_tenant_id, actor, row.id, &event).await {
            tracing::warn!(relocation_id = %row.id, %error, "the end of a tenant split or merge was not recorded at its source tenant");
        }
        Ok(())
    }

    /// Stops the run before anything changes: the tenant is served again, the run is `failed`. Work of turned-off
    /// modules this run marked failed at `queues` (tables, source database) — an earlier attempt that died after
    /// marking — waits again for its module.
    pub(super) async fn fail(
        &self,
        row: &Model,
        runner: &str,
        kind: &RelocationKind,
        queues: (&TenantTables, &crate::database::Database),
        error: Error,
    ) -> Result<(), Error> {
        let ids = Self::frozen_tenants(row, *kind);
        let message = crate::tenancy::moves::describe(&error);
        // Gỡ dấu TRƯỚC khi lượt thành `failed`: chết giữa chừng thì lần chạy lại vẫn ở bước đóng băng và gỡ lại.
        // Chỉ gỡ khi bên này còn giữ lease: bên chạy cũ đã mất lease mà gỡ thì bên đang chạy tiếp (đã giữ các dấu
        // đó) sẽ chép dữ liệu đi trong khi việc của module tắt lại chờ ở khách nguồn.
        self.hold_lease(row, runner).await?;
        let (tables, source) = queues;
        let note = super::super::policy::left_behind_note(row.id);
        let source_tenant = TenantId::from_uuid(row.source_tenant_id);
        for (table, _) in tables.queues() {
            let update = sea_orm::sea_query::Query::update()
                .table(sea_orm::sea_query::Alias::new(table))
                .value(
                    sea_orm::sea_query::Alias::new("failed_at"),
                    Option::<crate::time::Timestamp>::None,
                )
                .value(sea_orm::sea_query::Alias::new("last_error"), Option::<String>::None)
                .cond_where(crate::tenancy::relocate::Policies::marked_by(source_tenant, &note))
                .to_owned();
            sea_orm::ConnectionTrait::execute(source.write(), &update).await?;
        }
        let control = self.begin_control().await?;
        self.set_status(
            &control,
            &ids,
            &[TenantStatus::Maintenance, TenantStatus::Moving],
            TenantStatus::Active,
        )
        .await?;
        self.set_state(&control.transaction, row, runner, store::FAILED, |query| {
            Ok(query.col_expr(Column::Error, Expr::value(message.clone())))
        })
        .await?;
        control.commit().await?;
        let options = Options::parse(&row.options)?;
        let actor = row.created_by.map_or_else(Actor::system, Actor::user);
        let event = Failed(RelocationEvent::of(row, *kind, &options));
        self.record(row.source_tenant_id, actor, row.id, &event).await?;
        tracing::warn!(relocation_id = %row.id, error = %message, "tenant relocation failed; the tenants work again");
        Ok(())
    }
}

/// Due jobs and undelivered events of each tenant still waiting in the queues of its database (what the freeze step drains).
async fn pending_work(
    queues: &[(TenantTables, crate::database::Database, TenantId)],
    policies: &crate::tenancy::relocate::Policies,
) -> Result<u64, Error> {
    let mut waiting = 0;
    for (tables, database, tenant) in queues {
        for (table, kind) in tables.queues() {
            waiting += tables
                .count_matching(database, table, policies.pending(table, kind, *tenant))
                .await
                .map_err(transfer)?;
        }
    }
    Ok(waiting)
}
