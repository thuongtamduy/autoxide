//! The clean step of a split / merge: delete at the source what has gone.

use super::*;

impl TenantRelocations {
    /// `switched` → `cleaned`: deletes at the source the rows that have gone (referenced tables first,
    /// `Custom` tables last), on a split reopens the source tenant, then announces `kernel.relocation_finished` at the receiving tenant (moving the
    /// reporting store…).
    pub(in crate::data::tenancy::relocate) async fn clean(
        &self,
        row: &Model,
        runner: &str,
    ) -> Result<(), Error> {
        let (prepared, tables, resolved, context) = self.reopen(row).await?;
        let source = RelocationContext::begin_on(context.source()).await?;
        let transaction = &source.transaction;
        let mut deleted = 0;
        // Gộp: khách nguồn thôi tồn tại (`merged`, trạng thái cuối) — phần không đi theo (bảng `ephemeral`, `stay`,
        // hàng đợi) không ai dùng nữa, dọn như xoá hẳn khách, trừ bảng luật bắt giữ (`retained_tables`) và khoá của
        // khách (`kernel_tenant_keys`, `kernel_data_keys`): dòng còn giữ có thể được niêm phong bằng chúng, và huỷ khoá
        // (cả ở nhà cung cấp khoá) là việc của xoá hẳn khách.
        if prepared.kind == RelocationKind::Merge {
            let retained = self.setup.retained()?;
            // Hàng đợi (job, event) giữ dòng (không xoá im lặng; xoá hẳn khách đã gộp mới xoá) nhưng việc chưa xong
            // thành dead-letter kèm lý do: nó không được chạy dưới khách đã gộp, khi dữ liệu của nó đã đi. Trừ event
            // của chính lượt gộp này (`kernel.relocation_started`): vẫn giao.
            let keep = |table: &str| {
                retained.contains(&table)
                    || tables.kind(table) != crate::transfer::TableKind::Data
                    || [
                        crate::security::keys::schema::TENANT_KEYS,
                        crate::security::keys::schema::DATA_KEYS,
                    ]
                    .contains(&table)
            };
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
                    .value(Alias::new("failed_at"), now())
                    .value(
                        Alias::new("last_error"),
                        "the tenant was merged into another tenant; this work never ran",
                    )
                    .cond_where(
                        tenant_is(context.source_tenant())
                            .add(Expr::col(Alias::new("failed_at")).is_null())
                            .add(unfinished),
                    )
                    .to_owned();
                sea_orm::ConnectionTrait::execute(transaction, &update).await?;
            }
        }
        // Dòng đã đi (bảng `Select` chép theo lựa chọn). Lượt gộp xoá bảng không giữ ở trên TRƯỚC (theo thứ tự ngược
        // thứ tự tạo bảng): dòng ở lại có khoá ngoại không cascade trỏ dòng đi (hay dòng `merge_remap` bỏ) không chặn
        // lần xoá này; còn lại chỉ bảng luật bắt giữ.
        for table in resolved.iter().rev() {
            if let Treatment::Select { mode: Mode::Move, condition } = &table.treatment {
                deleted += tables
                    .delete_matching(transaction, &table.table, condition.clone())
                    .await
                    .map_err(transfer)?;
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
        source.commit().await?;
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
            self.set_status(&control, &[source], &[TenantStatus::Moving], TenantStatus::Active)
                .await?;
            control.commit().await?;
        }
        deleted += self
            .clean_blobs(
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
            deleted += crate::tenancy::erasure::delete_tenant_files(
                &self.registry,
                context.source_tenant().as_uuid(),
                prepared.source.placement_id,
                &waiting,
            )
            .await?;
        }
        let options = Options::parse(&row.options)?;
        let actor = row.created_by.map_or_else(Actor::system, Actor::user);
        let event = Finished(RelocationEvent::of(row, prepared.kind, &options));
        self.record(prepared.target_id, actor, row.id, &event).await?;
        tracing::info!(relocation_id = %row.id, deleted, "tenant relocation cleaned the source");
        self.set_state(self.control().write(), row, runner, store::CLEANED, Ok).await
    }
}
