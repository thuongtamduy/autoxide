//! The three data phases: copy, switch, clean the source.

use super::files::{Held, copy_files, delete_files, storage_error, tenant_prefix, verify};
use super::*;
use jiff::SignedDuration;

impl TenantMoves {
    /// `copying` → `copied`.
    pub(super) async fn copy(&self, moving: &Model, runner: &str) -> Result<Model, Error> {
        let tenant = TenantId::from_uuid(moving.tenant_id);
        let row = self.tenant_row(&moving.tenant_id.to_string()).await?;
        let (from, to) = (
            self.placement(moving.from_placement_id).await?,
            self.placement(moving.to_placement_id).await?,
        );
        // Máy chủ khác thấy `moving` sau tối đa TTL cache; request đã bắt đầu trước đó chạy xong
        // trong thời gian tối đa của một request.
        let ready_at =
            moving.moving_since + SignedDuration::try_from(self.settle).map_err(Error::internal)?;
        if let Ok(wait) = std::time::Duration::try_from(ready_at - Timestamp::now()) {
            tracing::info!(move_id = %moving.id, seconds = wait.as_secs(), "waiting for other servers to see the move");
            tokio::time::sleep(wait).await;
        }
        let source = self.database(&from).await?;
        let target = self.database(&to).await?;
        if let Some(problem) =
            self.schema_problems(&from, &source, &to, &target).await?.into_iter().next()
        {
            return Err(problem);
        }
        let tables = self.tables(&source, &target).await?;
        wait_claims(&source, &tables, tenant, super::CLAIM_WAIT).await?;
        // Dòng của khách khác giữ khoá của dòng sắp sang (ghi sau kế hoạch): chép không bao giờ qua. Huỷ lượt dời, khách
        // phục vụ lại, không để khách `moving` chờ người.
        if let Some(refusal) = self.refused_rows(&tables, (&source, &target), tenant, &to).await? {
            return self.abort_as(moving, runner, Some(&refusal)).await;
        }
        // File trước dòng: chép file hỏng thì đích chưa có gì đổi; chạy lại chép lại từ đầu.
        let files = match self.file_stores(&from, &to).await? {
            Some((from_store, to_store)) => {
                let held = Held { moves: self, moving, runner, to: &to.name };
                copy_files(&*from_store, &*to_store, &tenant_prefix(moving.tenant_id), &held)
                    .await
                    .map_err(|error| storage_error(&to.name, error))?
            }
            None => 0,
        };
        let context = TenantContext::new(
            tenant,
            row.slug.clone(),
            row.name.clone(),
            TenantStatus::Moving,
            PlacementId::from_uuid(to.id),
            target.clone(),
        );
        let actor = moving.requested_by.map_or_else(Actor::system, Actor::user);
        // Hỏi trước khi mở transaction: câu hỏi đi qua kết nối ghi, SQLite chỉ có một.
        let at_control = same_database(self.control(), &target).await.map_err(transfer)?;
        let transaction = target.begin_write().await?;
        let copied = match tables.copy(&source, &transaction, tenant).await {
            Ok(copied) => copied,
            Err(error) => {
                transaction.rollback().await?;
                // Dòng đó vừa được ghi, sau lần dò ở trên.
                let taken = self.refused_rows(&tables, (&source, &target), tenant, &to).await?;
                return match taken {
                    Some(refusal) => self.abort_as(moving, runner, Some(&refusal)).await,
                    None => Err(transfer(error)),
                };
            }
        };
        let event = TenantMoved {
            tenant_id: moving.tenant_id,
            from: from.name.clone(),
            to: to.name.clone(),
            rows: copied.iter().map(|table| table.rows).sum(),
        };
        let subject = format!("kernel.tenant:{}", moving.tenant_id);
        self.outbox
            .record(&crate::db::Raw::of(&transaction), &context, actor, Some(subject), &event)
            .await?;
        // Chép lâu hơn hạn lease mà bên khác đã nhận hay huỷ lượt dời: không commit dòng nào.
        self.commit_held(transaction, at_control, moving, runner, &to.name).await?;
        if let Err(error) = verify(&tables, &source, &target, tenant).await {
            // Bên khác vừa huỷ lượt và xoá dòng ở đích thì nói đúng điều đó, không phải lệch số dòng.
            self.hold_lease(moving, runner, &to.name).await?;
            return Err(error);
        }
        self.set_state(self.control().write(), moving, runner, &to.name, COPIED, Some(&copied))
            .await?;
        tracing::info!(move_id = %moving.id, tenant_id = %tenant, rows = event.rows, files, "tenant rows and files copied");
        self.find(moving.id).await
    }

    /// `copied` → `switched`: the tenant uses the new placement, `active`.
    pub(super) async fn switch(&self, moving: &Model, runner: &str) -> Result<Model, Error> {
        let tenant = TenantId::from_uuid(moving.tenant_id);
        let (from, to) = (
            self.placement(moving.from_placement_id).await?,
            self.placement(moving.to_placement_id).await?,
        );
        let source = self.database(&from).await?;
        let target = self.database(&to).await?;
        let tables = self.tables(&source, &target).await?;
        if let Err(error) = verify(&tables, &source, &target, tenant).await {
            // Nguồn đổi sau khi chép (không được xảy ra khi khách `moving`): lần chạy sau chép lại.
            self.set_state(self.control().write(), moving, runner, &to.name, COPYING, None).await?;
            return Err(error);
        }
        let at = Timestamp::now();
        let control = self.begin_control().await?;
        let transaction = &control.transaction;
        hold_placement(&control, to.id).await?;
        let switched = control
            .update::<TenantRow>()
            .set(TenantRow::PLACEMENT_ID, to.id)
            .set(TenantRow::STATUS, TenantStatus::Active.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, at)
            .filter(TenantRow::ID.eq(moving.tenant_id))
            .filter(TenantRow::PLACEMENT_ID.eq(from.id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Moving.as_str().to_owned()))
            .exec()
            .await?;
        if switched != 1 {
            return Err(Error::internal(format!(
                "tenant {} is no longer `moving` on `{}`; the move cannot switch it",
                moving.tenant_id, from.name
            )));
        }
        self.set_state(transaction, moving, runner, &to.name, SWITCHED, None).await?;
        control.commit().await?;
        self.registry.invalidate(tenant);
        tracing::info!(move_id = %moving.id, tenant_id = %tenant, placement = %to.name, "tenant switched to its new placement");
        self.find(moving.id).await
    }

    /// `switched` → `done`: deletes the tenant's rows at the source (`keep_source`: only the job queue and
    /// outbox).
    pub(super) async fn clean(&self, moving: &Model, runner: &str) -> Result<Model, Error> {
        let tenant = TenantId::from_uuid(moving.tenant_id);
        let (from, to) = (
            self.placement(moving.from_placement_id).await?,
            self.placement(moving.to_placement_id).await?,
        );
        let source = self.database(&from).await?;
        let target = self.database(&to).await?;
        // Chặn lần nữa ngay trước khi xoá: xoá "nguồn" là cùng database với đích thì mất dữ liệu.
        if same_database(&source, &target).await.map_err(transfer)? {
            return Err(errors::tenant_move_same_database(&to.name));
        }
        let tables = self.tables(&source, &target).await?;
        let keep = moving.keep_source;
        let at_control = same_database(self.control(), &source).await.map_err(transfer)?;
        let transaction = source.begin_write().await?;
        let deleted = tables
            .delete(&transaction, tenant, |table| !keep || tables.kind(table) != TableKind::Data)
            .await
            .map_err(transfer)?
            .iter()
            .map(|table| table.rows)
            .sum::<u64>();
        self.commit_held(transaction, at_control, moving, runner, &to.name).await?;
        let mut files = 0;
        if !keep && let Some((from_store, to_store)) = self.file_stores(&from, &to).await? {
            let held = Held { moves: self, moving, runner, to: &to.name };
            let prefix = tenant_prefix(moving.tenant_id);
            files = delete_files(&*from_store, &*to_store, &prefix, &held)
                .await
                .map_err(|error| storage_error(&from.name, error))?;
        }
        let control = self.begin_control().await?;
        if !keep {
            // Nguồn đã sạch: bản `keep_source` cũ ở đó (lượt dời trước) cũng đã mất.
            copy_gone(&control.transaction, moving.tenant_id, from.id).await?;
        }
        self.set_state(&control.transaction, moving, runner, &to.name, DONE, None).await?;
        control.commit().await?;
        tracing::info!(move_id = %moving.id, tenant_id = %tenant, deleted, files, keep_source = keep, "tenant move done");
        self.find(moving.id).await
    }
}
