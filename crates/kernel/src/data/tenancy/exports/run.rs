//! Running an export: the `kernel.export_tenant` job makes sure `kernel.tenant_export_requested` is recorded, writes
//! the file, stops when the export is cancelled, ends the run.

use super::*;

/// How a running export ends in [`TenantExports::finish_running`].
enum Ending {
    /// The file is written.
    Ready { tables: String, size: i64, expires: Timestamp },
    /// The run failed but its job may retry: only the error is recorded.
    Error(String),
}

// Event giao xong bị xoá sau 7 ngày (`KEEP_DELIVERED` của bộ phát): id cố định chỉ chặn được bản trùng trong
// khoảng đó, nên job chỉ ghi bù trong 6 ngày sau lúc xin; lâu hơn thì lượt thất bại thay vì xuất mà thiếu event.
const REQUESTED_EVENT_WINDOW: SignedDuration = SignedDuration::from_hours(24 * 6);

/// An [`Actor`] as job payload: the whole actor (access path, API key, kind), not only the user, so the event the
/// job writes shows the same "who, by which path" as the request would have.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Requester {
    user_id: Option<Uuid>,
    api_key_id: Option<Uuid>,
    public: bool,
    access: crate::access::AccessPath,
    kind: Option<crate::access::ActorKind>,
    // Payload xếp trước khi có trường này vẫn đọc được: không qua MCP.
    #[serde(default)]
    via_mcp: bool,
}

impl From<Actor> for Requester {
    fn from(actor: Actor) -> Self {
        Requester {
            user_id: actor.user_id,
            api_key_id: actor.api_key_id,
            public: actor.public,
            access: actor.access,
            kind: actor.kind,
            via_mcp: actor.via_mcp,
        }
    }
}

impl From<Requester> for Actor {
    fn from(requester: Requester) -> Self {
        Actor {
            user_id: requester.user_id,
            api_key_id: requester.api_key_id,
            public: requester.public,
            access: requester.access,
            kind: requester.kind,
            via_mcp: requester.via_mcp,
        }
    }
}

impl Job for ExportTenant {
    const KIND: &'static str = EXPORT_TENANT;
}

impl TenantExports {
    /// Whether export `id` was stopped from outside — cancelled, marked `failed` while this run still wrote (the
    /// worker lost its lease, the job gave up), or gone (the tenant was erased): its file must not stay. Read errors
    /// count as "not stopped": the next check retries.
    async fn was_stopped(&self, id: Uuid) -> bool {
        match self.find_any(id).await {
            Ok(Some(row)) => stopped(&row.status),
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// Export `id` whatever its tenant (the job knows only the export), on the latest committed data.
    async fn find_any(&self, id: Uuid) -> Result<Option<ExportRow>, Error> {
        self.plane()
            .sweep_all_tenants(&EXPORT_ROWS)?
            .read_latest()
            .find::<ExportRow>()
            .filter(ExportRow::ID.eq(id))
            .one()
            .await
    }

    /// Ends running export `id` with `end`, unless it was cancelled meanwhile (`false`).
    async fn finish_running(&self, id: Uuid, end: Ending) -> Result<bool, Error> {
        let write = self.plane().sweep_all_tenants(&EXPORT_ROWS)?.begin_write().await?;
        let update = write
            .update::<ExportRow>()
            .set(ExportRow::UPDATED_AT, Timestamp::now())
            .filter(ExportRow::ID.eq(id))
            .filter(ExportRow::STATUS.eq("running".to_owned()));
        let update = match end {
            Ending::Ready { tables, size, expires } => update
                .set(ExportRow::STATUS, "ready".to_owned())
                .set(ExportRow::TABLES, tables)
                .set(ExportRow::SIZE, Some(size))
                .set(ExportRow::EXPIRES_AT, Some(expires))
                .set(ExportRow::ERROR, None),
            Ending::Error(message) => update.set(ExportRow::ERROR, Some(message)),
        };
        let changed = update.exec().await?;
        write.commit().await?;
        Ok(changed > 0)
    }

    /// Deletes the (partial) file of a cancelled or failed export; a failure is only logged.
    pub(super) async fn discard_file(&self, tenant: TenantId, id: Uuid) {
        let deleted = match self.registry.tenant(tenant).await {
            Ok(context) => match self.store(&context) {
                Ok(store) => store.delete(&key(id)).await,
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        if let Err(error) = deleted {
            tracing::warn!(export_id = %id, error = %error, "file of a cancelled or failed export not deleted");
        }
    }

    /// Runs export `id`: writes the file to the tenant's store, then `ready`. A failed run keeps the export
    /// `running` with its `error` and lets the job retry; when the job gives up, [`give_up`](Self::give_up) marks it
    /// `failed`. While the tenant is being moved it does not start (`tenant_moving`: the queue puts the job back).
    async fn run(&self, id: Uuid, requester: Option<Actor>) -> Result<(), Error> {
        let Some(row) = self.find_any(id).await? else {
            return Ok(());
        };
        let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
        if ["pending", "running"].contains(&row.status.as_str()) {
            // Khách đang dời: ghi event hay đọc dữ liệu bây giờ là ở nguồn cũ — chờ dời xong.
            let context = self.tenant_not_moving(tenant).await?;
            // Khách đã xoá / gộp: không ghi event, không xuất gì nữa.
            if gone(&context) {
                self.fail_unfinished(id, "the tenant was deleted".to_owned(), true).await?;
                self.discard_file(tenant, id).await;
                return Ok(());
            }
        }
        // Job xếp trước khi payload có người xin (`None`): lần xin đã ghi event rồi.
        if let Some(requester) = requester
            && !self.ensure_requested_event(tenant, requester, &row).await?
        {
            return Ok(());
        }
        if row.status == "cancelled" {
            // Lần chạy trước có thể đã ghi xong file rồi worker dừng: xoá lại (xoá thứ không có cũng không sao).
            self.discard_file(tenant, id).await;
            return Ok(());
        }
        if !["pending", "running"].contains(&row.status.as_str()) {
            return Ok(());
        }
        let write = self.plane().tenant(tenant).begin_write().await?;
        let started = write
            .update::<ExportRow>()
            .set(ExportRow::STATUS, "running".to_owned())
            .set(ExportRow::UPDATED_AT, Timestamp::now())
            .filter(ExportRow::ID.eq(id))
            .filter(ExportRow::STATUS.is_in(unfinished_states()))
            .exec()
            .await?;
        write.commit().await?;
        if started == 0 {
            // Bị huỷ giữa lúc đọc và lúc bắt đầu.
            return Ok(());
        }
        // `select!`: ghi file và vòng kiểm "đã bị dừng chưa" chạy song song; bị huỷ / bị đánh dấu thất bại thì bỏ (drop)
        // việc ghi.
        let stopped = async {
            loop {
                tokio::time::sleep(CANCEL_POLL).await;
                if self.was_stopped(id).await {
                    return;
                }
            }
        };
        let written = tokio::select! {
            written = self.write_file(tenant, id) => Some(written),
            () = stopped => None,
        };
        let Some(written) = written else {
            self.discard_file(tenant, id).await;
            tracing::info!(tenant_id = %tenant, export_id = %id, "tenant export stopped: cancelled or failed");
            return Ok(());
        };
        match written {
            Ok((tables, size)) => {
                let expires = Timestamp::now() + self.retention;
                let tables = serde_json::to_string(&tables).map_err(Error::internal)?;
                let ready =
                    self.finish_running(id, Ending::Ready { tables, size, expires }).await?;
                if !ready {
                    // Không còn `running`: bị huỷ, hay đã `failed` trong lúc lần chạy này còn ghi (worker mất lease, job
                    // hết lượt thử và `give_up` đã xoá file) thì xoá file vừa ghi nốt — không ai tải được nó; còn lại là
                    // một lần chạy khác của cùng job đã kết thúc lượt này (file của nó là file thật, không được xoá).
                    if self.was_stopped(id).await {
                        self.discard_file(tenant, id).await;
                    }
                    return Ok(());
                }
                tracing::info!(tenant_id = %tenant, export_id = %id, size, "tenant export ready");
                Ok(())
            }
            Err(error) => {
                let message: String = error.to_string().chars().take(2000).collect();
                // Giữ `running` (lần chạy lại tiếp tục được), chỉ ghi lỗi để người xem thấy; job hết lượt thử thì
                // `give_up` đặt `failed` — kể cả khi worker chết giữa lượt cuối.
                let still_running = self.finish_running(id, Ending::Error(message)).await?;
                if still_running {
                    return Err(error);
                }
                // Đã bị huỷ / đã thất bại: không phải lỗi, không chạy lại; phần file dở (nếu nơi lưu để lại) xoá đi.
                if self.was_stopped(id).await {
                    self.discard_file(tenant, id).await;
                }
                Ok(())
            }
        }
    }

    /// Makes sure `kernel.tenant_export_requested` of unfinished export `row` exists before any file is written (the
    /// request may have failed to write it): `false` when the run must stop (marked `failed`). A run whose event can
    /// no longer be written once (past [`REQUESTED_EVENT_WINDOW`]) fails instead of exporting without it; an event
    /// that cannot be written now fails this attempt (the job retries; when it gives up, so does the run).
    async fn ensure_requested_event(
        &self,
        tenant: TenantId,
        requester: Actor,
        row: &ExportRow,
    ) -> Result<bool, Error> {
        if !["pending", "running"].contains(&row.status.as_str()) {
            return Ok(true);
        }
        if row.created_at < Timestamp::now() - REQUESTED_EVENT_WINDOW {
            let message = "the run waited more than 6 days to start, too late to make sure its audit event is \
                           recorded; request a new export";
            self.fail_unfinished(row.id, message.to_owned(), true).await?;
            return Ok(false);
        }
        if let Err(error) = self.record_requested(tenant, requester, row).await {
            // Khách vừa bắt đầu dời: không phải lỗi, hàng đợi trả job về chờ.
            if error.code() != "tenant_moving" {
                let message: String = format!("the audit event could not be recorded: {error}")
                    .chars()
                    .take(2000)
                    .collect();
                self.fail_unfinished(row.id, message, false).await?;
            }
            return Err(error);
        }
        Ok(true)
    }

    /// Marks unfinished export `id` `failed` with `error`, once its job has given up. A failure is only logged.
    async fn give_up(&self, id: Uuid, error: &str) {
        let message: String = error.chars().take(2000).collect();
        match self.fail_unfinished(id, message, true).await {
            Ok(()) => {
                tracing::error!(export_id = %id, "tenant export failed: its job ran out of retries")
            }
            Err(error) => {
                tracing::warn!(export_id = %id, %error, "tenant export not marked as failed")
            }
        }
        // Lượt thất bại có thể để lại file dở (worker mất lease giữa lúc ghi, lượt thử cuối hết giờ): xoá, không ai
        // tải được file của lượt `failed`. Xoá thứ không có cũng không sao; lỗi chỉ ghi log (lượt dọn hằng ngày quét kho
        // tìm file không còn dòng nào cần).
        if let Ok(Some(row)) = self.find_any(id).await
            && row.status == "failed"
        {
            self.discard_file(TenantId::from_uuid(row.tenant_id.as_uuid()), id).await;
        }
    }

    /// Tenant `tenant`, unless it is being moved to another placement (`tenant_moving`): what is written into it now
    /// would land at the old placement, after its data was copied.
    pub(super) async fn tenant_not_moving(&self, tenant: TenantId) -> Result<TenantContext, Error> {
        let context = self.registry.tenant(tenant).await?;
        if context.status() == super::super::TenantStatus::Moving {
            return Err(super::super::errors::tenant_moving());
        }
        Ok(context)
    }

    /// Sets `error` of unfinished export `id`, and `failed` when `last`.
    async fn fail_unfinished(&self, id: Uuid, message: String, last: bool) -> Result<(), Error> {
        let write = self.plane().sweep_all_tenants(&EXPORT_ROWS)?.begin_write().await?;
        let mut update = write
            .update::<ExportRow>()
            .set(ExportRow::ERROR, Some(message))
            .set(ExportRow::UPDATED_AT, Timestamp::now());
        if last {
            update = update.set(ExportRow::STATUS, "failed".to_owned());
        }
        update
            .filter(ExportRow::ID.eq(id))
            .filter(ExportRow::STATUS.is_in(unfinished_states()))
            .exec()
            .await?;
        write.commit().await
    }

    /// Writes the JSON Lines file of tenant `tenant`; returns the row count per table and the file size.
    async fn write_file(
        &self,
        tenant: TenantId,
        id: Uuid,
    ) -> Result<(Vec<super::super::moves::TenantTableRows>, i64), Error> {
        let context = self.registry.tenant(tenant).await?;
        let store = self.store(&context)?;
        let (modules, control_plane) = self.setup.tenant_tables()?;
        let hidden = self.setup.secret_columns()?;
        let unexported = self.setup.unexported_tables()?;
        let database = context.database().clone();
        let tables =
            crate::transfer::TenantTables::read(&database, &database, &modules, &control_plane)
                .await
                .map_err(|error| Error::internal(error.to_string()))?;
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        let header = super::format::header(tenant, Timestamp::now());
        let mut first = serde_json::to_vec(&header).map_err(Error::internal)?;
        first.push(b'\n');
        sender.send(Ok(bytes::Bytes::from(first))).await.map_err(Error::internal)?;
        // `unfold`: biến đầu nhận của kênh thành luồng byte cho nơi lưu đọc dần.
        let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|item| (item, receiver))
        });
        let key = key(id);
        let producer = async move {
            let result = tables.export(&database, tenant, &sender, &hidden, &unexported).await;
            if let Err(error) = &result {
                let _ = sender.send(Err(Error::internal(error.to_string()))).await;
            }
            // Đóng kênh: nơi lưu biết đã hết nội dung.
            drop(sender);
            result
        };
        let (stored, exported) = tokio::join!(store.put(&key, Box::pin(stream)), producer);
        let exported = exported.map_err(|error| Error::internal(error.to_string()))?;
        let size = stored?;
        let tables = exported
            .into_iter()
            .map(|table| super::super::moves::TenantTableRows {
                table: table.table,
                rows: table.rows,
            })
            .collect();
        Ok((tables, i64::try_from(size).unwrap_or(i64::MAX)))
    }
}

/// Tenant `context` was erased or merged: only its tombstone is left in the registry.
pub(super) fn gone(context: &TenantContext) -> bool {
    matches!(
        context.status(),
        super::super::TenantStatus::Deleted | super::super::TenantStatus::Merged
    )
}

/// An export in this state was ended from outside the run: its file is not (or no longer) wanted.
fn stopped(status: &str) -> bool {
    status == "cancelled" || status == "failed"
}

/// Runner of the job `kernel.export_tenant`.
pub(crate) struct ExportRunner(pub(crate) Arc<TenantExports>);

#[async_trait::async_trait]
impl JobHandler for ExportRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: ExportTenant =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.run(payload.export_id, payload.requested_by.map(Into::into)).await
    }

    /// The job ran out of retries (its last attempt failed, or the worker stopped during it): the export is
    /// `failed`, not `running` forever.
    async fn gave_up(&self, job: &JobContext, error: &str) {
        if let Ok(payload) = serde_json::from_value::<ExportTenant>(job.payload.clone()) {
            self.0.give_up(payload.export_id, error).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nguoi_xin_qua_payload_giu_du_duong_vao_key_va_loai() {
        let actor = Actor {
            user_id: Some(Uuid::from_u128(1)),
            api_key_id: Some(Uuid::from_u128(2)),
            public: false,
            access: crate::access::AccessPath::Support(Uuid::from_u128(3)),
            kind: Some(crate::access::ActorKind::Agent),
            via_mcp: true,
        };
        let payload =
            ExportTenant { export_id: Uuid::from_u128(4), requested_by: Some(actor.into()) };
        let back: ExportTenant =
            serde_json::from_value(serde_json::to_value(&payload).unwrap()).unwrap();
        assert_eq!(back.requested_by.map(Actor::from), Some(actor));
        // Payload xếp trước khi có trường này: không có người xin.
        let old: ExportTenant =
            serde_json::from_value(serde_json::json!({"export_id": Uuid::from_u128(4)})).unwrap();
        assert!(old.requested_by.is_none());
    }
}
