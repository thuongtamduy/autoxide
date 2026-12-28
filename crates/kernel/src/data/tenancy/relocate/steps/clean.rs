//! The clean step of a split / merge: delete at the source what has gone.

use super::*;
use crate::time::Timestamp;

impl TenantRelocations {
    /// `switched` → `cleaned`: deletes at the source the rows that have gone (tables that point to others first,
    /// `Custom` tables last; on a merge every row the merged tenant does not keep), on a split reopens the source tenant, then announces `kernel.relocation_finished` at the receiving tenant (moving the
    /// reporting store…).
    pub(in crate::data::tenancy::relocate) async fn clean(
        &self,
        row: &Model,
        runner: &str,
    ) -> Result<(), Error> {
        let (prepared, tables, resolved, context) = self.reopen(row, runner).await?;
        let merge = prepared.kind == RelocationKind::Merge;
        // Việc hẹn giờ đã sang cùng bản ghi: xoá ở nguồn, cùng transaction với bản ghi, trước khi khách nào chạy lại được.
        // Gộp: đúng những job có ở khách nhận (job trùng việc khách nhận đang chờ, job của bản ghi bị bỏ lại thì không sang).
        let mut moved =
            self.setup.policies()?.waiting_jobs(&tables, &resolved, &context, false).await?;
        if merge {
            for waiting in &mut moved {
                waiting.going = super::super::jobs::arrived(&tables, waiting, &context).await?;
            }
        }
        let lease = self.lease(row, runner);
        let mut source = RelocationContext::begin_on(context.source()).await?;
        if !merge {
            // Trước khi xoá: module giữ lại thứ còn phải áp ở khách nguồn (lệnh cấm giữ ở nhánh), cùng transaction.
            source = self.setup.policies()?.keep_on_split(&context, source).await?;
        }
        let transaction = &source.transaction;
        let mut deleted = 0;
        let retained = self.setup.retained()?;
        // Một vòng ngược thứ tự tạo bảng (bảng trỏ tới bảng khác trước): lượt gộp xoá mọi dòng của khách bị gộp ở bảng
        // không giữ (dòng ở lại có khoá ngoại không cascade không chặn), bảng giữ chỉ xoá dòng đã đi; lượt tách xoá dòng
        // đã đi. Thứ tự này đúng cho khoá ngoại theo cả hai chiều giữa bảng giữ và bảng không giữ.
        for table in resolved.iter().rev() {
            let condition =
                if merge && !super::super::plan::kept_on_merge(&tables, &retained, &table.table) {
                    Some(tenant_is(context.source_tenant()))
                } else {
                    table.treatment.leaving().cloned()
                };
            if let Some(condition) = condition {
                deleted += tables
                    .delete_matching(transaction, &table.table, condition)
                    .await
                    .map_err(transfer)?;
            }
        }
        for waiting in moved.iter().filter(|waiting| !waiting.going.is_empty()) {
            deleted += tables
                .delete_matching(transaction, &waiting.queue, waiting.leaving(&context))
                .await
                .map_err(transfer)?;
        }
        // Gộp: khách nguồn thôi tồn tại (`merged`, trạng thái cuối) — phần không đi theo (bảng `ephemeral`, `stay`,
        // hàng đợi) không ai dùng nữa, dọn như xoá hẳn khách, trừ bảng luật bắt giữ (`retained_tables`) và khoá của
        // khách (`kernel_tenant_keys`, `kernel_data_keys`): dòng còn giữ có thể được niêm phong bằng chúng, và huỷ khoá
        // (cả ở nhà cung cấp khoá) là việc của xoá hẳn khách.
        if merge {
            // Hàng đợi (job, event) giữ dòng (không xoá im lặng; xoá hẳn khách đã gộp mới xoá) nhưng việc chưa xong
            // thành dead-letter kèm lý do: nó không được chạy dưới khách đã gộp, khi dữ liệu của nó đã đi. Trừ event
            // của chính lượt gộp này (`kernel.relocation_started`): vẫn giao.
            // Lưới an toàn: bảng của khách không nằm trong `resolved` (vòng trên đã xoá phần còn lại, thường 0 dòng).
            let keep = |table: &str| super::super::plan::kept_on_merge(&tables, &retained, table);
            deleted += tables
                .delete(transaction, context.source_tenant(), |table| !keep(table))
                .await
                .map_err(transfer)?
                .iter()
                .fold(0, |total, table| total + table.rows);
            let own = format!("kernel.relocation:{}", row.id);
            for (table, kind) in tables.queues() {
                let mut unfinished = match kind {
                    crate::transfer::TableKind::Jobs => {
                        Condition::all().add(Expr::col(Alias::new("completed_at")).is_null())
                    }
                    _ => Condition::all().add(Expr::col(Alias::new("delivered_at")).is_null()),
                };
                // Outbox có `subject`; bảng giao theo người nhận (`kernel_event_deliveries`) trỏ `event_id` về outbox
                // `kernel_events`, nơi event của lượt gộp nằm.
                if tables.has_column(table, "subject") {
                    unfinished = unfinished.add(
                        Condition::any()
                            .add(Expr::col(Alias::new("subject")).is_null())
                            .add(Expr::col(Alias::new("subject")).ne(own.clone())),
                    );
                } else if tables.has_column(table, "event_id") {
                    let own_events = Query::select()
                        .column(Alias::new("id"))
                        .from(Alias::new(crate::event::table_name("kernel")))
                        .cond_where(tenant_is(context.source_tenant()))
                        .and_where(Expr::col(Alias::new("subject")).eq(own.clone()))
                        .to_owned();
                    unfinished = unfinished
                        .add(Expr::col(Alias::new("event_id")).not_in_subquery(own_events));
                }
                let update = Query::update()
                    .table(Alias::new(table))
                    .value(Alias::new("failed_at"), Timestamp::now())
                    .value(Alias::new("last_error"), crate::job::MERGED)
                    .cond_where(
                        tenant_is(context.source_tenant())
                            .add(Expr::col(Alias::new("failed_at")).is_null())
                            .add(unfinished),
                    )
                    .to_owned();
                sea_orm::ConnectionTrait::execute(transaction, &update).await?;
            }
        }
        // Tách: bản ghi rời khách nguồn, thiết bị của nó không bao giờ nhận dấu xoá — mốc "đồng bộ lại từ đầu" cho khách
        // nguồn ở mọi bảng đồng bộ, cùng transaction với lần xoá, khi khách nguồn còn `moving` (không lần ghi nào chưa
        // commit có ID nhỏ hơn mốc). Mỗi lượt một mốc: chạy lại bước này không ép thiết bị vừa tải lại tải lại lần nữa.
        // (Gộp: khách nguồn thôi tồn tại, không ai đồng bộ với nó nữa.)
        if prepared.kind == RelocationKind::Split {
            let policies = self.setup.policies()?;
            for table in resolved.iter().filter(|table| policies.is_sync_table(&table.table)) {
                sync::mark_reset(transaction, &table.table, context.source_tenant(), row.id)
                    .await?;
            }
        }
        context.held_at_source(source).commit().await?;
        // Bảng `Custom`: sau khi phần của kernel commit, mỗi bảng tự dọn theo lô (audit có thể hàng triệu dòng); lỗi thì
        // chạy lại bước này từ đầu, bảng xoá phần còn lại. Trước khi khách nguồn của lượt tách phục vụ lại.
        for table in resolved.iter().rev() {
            if let Treatment::Custom(handler) = &table.treatment {
                deleted += handler.clean_from(&context).await?;
            }
        }
        if prepared.kind == RelocationKind::Split {
            // Phần đã đi đã xoá: khách nguồn phục vụ lại (trước khi dọn file — kho file hỏng không giữ khách 503).
            let control = self.begin_control().await?;
            let source = prepared.source.id;
            let opened = self
                .set_status(&control, &[source], &[TenantStatus::Moving], TenantStatus::Active)
                .await?;
            // Chạy lại bước này thì khách đã mở. Trạng thái khác: báo lỗi, không để lượt `done` với khách không phục vụ.
            if opened != 1 {
                let row =
                    control.find::<TenantRow>().filter(TenantRow::ID.eq(source)).one().await?;
                let status = row.map(|row| row.status).unwrap_or_default();
                if status != TenantStatus::Active.as_str() {
                    return Err(Error::internal(format!(
                        "tenant {source} is `{status}`, not `moving`; the split cannot open it"
                    )));
                }
            }
            lease.hold_in(&control.transaction).await?;
            control.commit().await?;
        }
        deleted += self
            .clean_blobs(
                (&tables, &resolved),
                &context,
                prepared.source.placement_id,
                prepared_target_placement(&prepared),
            )
            .await?;
        // Gộp: file còn lại của khách nguồn (bản xuất, file của dòng không đi theo) không ai dùng nữa — dọn như xoá
        // hẳn khách. File của dòng đã đi mà khách nhận chưa có bản (chép hỏng, đích không có nơi lưu) thì giữ: dòng đã
        // đi còn trỏ tới nó, `clean_blobs` chỉ xoá file đích đã có.
        if prepared.kind == RelocationKind::Merge {
            let waiting: std::collections::HashSet<String> = self
                .blobs(&context, prepared.source.placement_id)
                .await?
                .into_iter()
                .map(|(key, _)| key)
                .collect();
            context.hold().await?;
            deleted += crate::tenancy::erasure::delete_tenant_files(
                &self.registry,
                context.source_tenant().as_uuid(),
                prepared.source.placement_id,
                &waiting,
            )
            .await?;
        }
        if merge {
            let receiving = context.target_tenant().as_uuid();
            super::super::combine::forget(context.target(), receiving, row.id).await?;
        }
        let options = Options::parse(&row.options)?;
        let actor = row.created_by.map_or_else(Actor::system, Actor::user);
        let event = Finished(RelocationEvent::of(row, prepared.kind, &options));
        self.record_held(&lease, prepared.target_id, actor, row.id, &event, Vec::new()).await?;
        tracing::info!(relocation_id = %row.id, deleted, "tenant relocation cleaned the source");
        self.set_state(self.control().write(), row, runner, store::CLEANED, Ok).await
    }
}
