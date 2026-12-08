//! Sửa bài: update, update_inner và apply (áp thay đổi lên bản ghi).

use super::*;
use autoxide_kernel::time::{Duration, Timestamp};

impl ContentService {
    /// Sửa bản nháp của mục `id`. Cần `content.write`. Mục đang công khai thì bật
    /// `has_unpublished_changes`; bản công khai không đổi tới khi đăng lại.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fields: EntryFields,
        save_revision: bool,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        let revise = Revise {
            forced: save_revision.then_some(Reason::ExplicitSave),
            restored_from: None,
            turn: None,
        };
        self.update_inner(tenant, principal, id, fields, revise, expected).await
    }

    /// Sửa bản nháp; `revise`: revision bắt buộc ghi và có phải khôi phục không.
    pub(crate) async fn update_inner(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fields: EntryFields,
        revise: Revise,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        let Revise { forced, restored_from, turn } = revise;
        permissions::require_create(principal)?;
        let before = tenant
            .db()
            .read()
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(id))?;
        permissions::require_org(principal, tenant, &before, permissions::Need::Write).await?;
        permissions::require_write(principal, &before)?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let mut problems = Vec::new();
        let mut candidate = before.clone();
        let slug_changed = fields.slug.as_ref().is_some_and(|slug| slug.trim() != before.slug);
        // Bỏ nhãn "viết từ gợi ý của AI" là quyết định biên tập: chỉ người được đăng.
        if before.ai_assisted && fields.ai_assisted == Some(false) {
            principal.may_attempt(&permissions::CONTENT_PUBLISH).map_err(|_| ai_label_locked())?;
        }
        let mut fields = fields;
        let field_target = self.entry_field_target(tenant, &before).await?;
        if let Some(custom) = fields.custom_fields.take() {
            let current = stored_custom(&before);
            candidate.custom_fields = self
                .custom_values(
                    tenant,
                    &field_target,
                    Some(&custom),
                    current.as_ref(),
                    false,
                    &mut problems,
                )
                .await?;
        }
        self.apply(tenant, &mut candidate, fields, &mut problems).await?;
        mark_agent_written(principal, &mut candidate);
        if !problems.is_empty() {
            return Err(invalid(problems));
        }
        let now = now();
        candidate.updated_at = now;
        if Status::of(&before) == Status::Published {
            candidate.has_unpublished_changes = true;
        }
        let reason = if forced.is_some() {
            forced
        } else if now.since(before.revised_at) > Duration::from_mins(BACKGROUND_SAVE_MINUTES) {
            Some(Reason::BackgroundSave)
        } else {
            None
        };
        if reason.is_some() {
            candidate.revised_at = now;
        }

        let transaction = tenant.db().begin_write().await?;
        // Kiểm lại luật ghi trong transaction (khoá nút; kiểm trên kết nối đọc có thể trễ). Nút và người tạo của mục
        // không đổi khi sửa, nên `before` là đủ.
        permissions::require_write_in(
            principal,
            &transaction,
            tenant,
            &before,
            permissions::Need::Write,
        )
        .await?;
        if let Some(turn) = turn {
            crate::ai::pages::require_queued(&transaction, turn).await?;
        }
        if slug_changed && slug_taken(&transaction, &candidate).await? {
            return Err(slug_conflict(&candidate.slug));
        }
        // Phiên bản đã đọc (`If-Match`), hay ít nhất "chưa ai sửa từ lúc đọc ở trên".
        let update = changed_columns(&transaction, &before, &candidate)
            .filter(Entry::UPDATED_AT.eq(expected.unwrap_or(before.updated_at)));
        let after = match update.returning().await {
            Ok(rows) => rows.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?,
            Err(error) if autoxide_kernel::db::is_unique_violation(&error) => {
                return Err(slug_conflict(&candidate.slug));
            }
            Err(error) => return Err(error),
        };
        if after.custom_fields != before.custom_fields {
            self.custom_fields
                .write_index(
                    &transaction,
                    tenant,
                    "content",
                    &field_target,
                    after.id,
                    &stored_custom(&after).unwrap_or_default(),
                )
                .await?;
        }
        if let Some(reason) = reason {
            revisions::record(&transaction, tenant, &after, reason, Some(principal.user_id()), now)
                .await?;
        }
        let after_summary = EntrySnapshot { restored_from, ..summary(&after) };
        let change = Change::updated(summary(&before), after_summary);
        self.enqueue_index(tenant, &transaction, id).await?;
        let actor = Actor::from(principal);
        let subject = events::entry_subject(id);
        if restored_from.is_some() {
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::EntryRestored(change))
                .await?;
        } else {
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    subject,
                    &events::EntryUpdated::Draft(Box::new(change)),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(after)
    }

    /// Kiểm giá trị trường tự định nghĩa (bước 51 P19) theo định nghĩa của khách; lỗi vào
    /// `problems` (đường dẫn `custom_fields.<key>`). Trả JSON để lưu; `None` khi không có gì.
    pub(crate) async fn custom_values(
        &self,
        tenant: &TenantContext,
        target: &str,
        incoming: Option<&serde_json::Map<String, Value>>,
        current: Option<&serde_json::Map<String, Value>>,
        creating: bool,
        problems: &mut Vec<FieldError>,
    ) -> Result<Option<String>, Error> {
        match self.custom_fields.validate(tenant, target, incoming, current, creating).await {
            Ok(values) if values.is_empty() => Ok(None),
            Ok(values) => Ok(Some(Value::Object(values).to_string())),
            Err(error) if error.code() == "kernel.custom_field_invalid" => {
                problems.extend(error.fields().iter().cloned());
                Ok(current.map(|current| Value::Object(current.clone()).to_string()))
            }
            Err(error) => Err(error),
        }
    }

    /// Kiểm thân bài theo loại của nó: thân `rich` (ProseMirror) hay thân `layout` (cây
    /// khối, bước 67 — chỉ trang). Lỗi vào `problems`; trả chữ và ID `media` trích được.
    pub(crate) async fn check_body(
        &self,
        tenant: &TenantContext,
        kind: &str,
        body: &Value,
        problems: &mut Vec<FieldError>,
    ) -> Result<body::BodyInfo, Error> {
        let embed_hosts = self.embed_hosts(tenant).await?;
        let checked = if layout::is_layout(body) {
            // Trang, và mục của loại tự định nghĩa (loại khai `body = layout` thì giao diện dựng bố cục).
            if kind != "page" && kind != "custom" {
                problems.push(FieldError::new(
                    "body.type",
                    "invalid",
                    "only pages can have a `layout` body; posts use a `doc` body",
                ));
                return Ok(body::BodyInfo::default());
            }
            // Khối "trường của mục đang xem" chỉ có nghĩa trong trang chi tiết của loại nội dung.
            for (name, id, _) in layout::blocks_of(body) {
                if name == crate::blocks::ENTRY_FIELD.name {
                    problems.push(
                        FieldError::new(
                            "body",
                            "block_not_allowed",
                            "block `{id}`: `content.entry_field` is only for the detail layout of a content type (`detail_layout` of `PATCH /types/<key>`)",
                        )
                        .with_param("id", id),
                    );
                }
            }
            let usable = self.usable_blocks(tenant).await?;
            layout::check(body, &self.blocks, &usable, &embed_hosts)
        } else {
            body::check(body, self.config.max_body_bytes, &embed_hosts)
        };
        Ok(checked.unwrap_or_else(|errors| {
            problems.extend(errors);
            body::BodyInfo::default()
        }))
    }

    /// Áp `fields` lên `candidate` rồi kiểm toàn bộ (mọi lỗi vào `problems`); tính văn bản
    /// thuần, số chữ, thời gian đọc, khoá tìm; kiểm ảnh có tồn tại (qua `media`).
    pub(crate) async fn apply(
        &self,
        tenant: &TenantContext,
        candidate: &mut Entry,
        fields: EntryFields,
        problems: &mut Vec<FieldError>,
    ) -> Result<(), Error> {
        let trim = |value: Option<String>| value.map(|value| value.trim().to_owned());
        if let Some(title) = trim(fields.title) {
            candidate.title = title;
        }
        if (candidate.title.is_empty() || candidate.title.chars().count() > TITLE_MAX)
            && !problems.iter().any(|p| p.field == "title")
        {
            problems.push(
                FieldError::new("title", "length", "must be 1 to {title_max} characters")
                    .with_param("title_max", TITLE_MAX),
            );
        }
        match trim(fields.slug) {
            Some(slug) if slug.is_empty() => {
                candidate.slug =
                    autoxide_kernel::unstable::slug::from_title(&candidate.title, candidate.id);
            }
            Some(slug) => {
                if !autoxide_kernel::unstable::slug::is_valid(&slug) {
                    problems.push(FieldError::new(
                        "slug",
                        "invalid",
                        "must be lower-case letters and digits in groups joined by `-`, at most 100 characters",
                    ));
                }
                candidate.slug = slug;
            }
            None if candidate.slug.is_empty() => {
                candidate.slug =
                    autoxide_kernel::unstable::slug::from_title(&candidate.title, candidate.id);
            }
            None => {}
        }
        for (field, value, target, max) in [
            ("excerpt", fields.excerpt, &mut candidate.excerpt, EXCERPT_MAX),
            (
                "featured_media_alt",
                fields.featured_media_alt,
                &mut candidate.featured_media_alt,
                ALT_MAX,
            ),
            ("meta_title", fields.meta_title, &mut candidate.meta_title, META_TITLE_MAX),
            (
                "meta_description",
                fields.meta_description,
                &mut candidate.meta_description,
                META_DESCRIPTION_MAX,
            ),
        ] {
            check_length(field, value.as_deref(), max, problems);
            if let Some(value) = value {
                *target = value.trim().to_owned();
            }
        }
        check_url("canonical_url", fields.canonical_url.as_deref(), problems);
        if let Some(url) = fields.canonical_url {
            candidate.canonical_url = url.trim().to_owned();
        }
        if let Some(noindex) = fields.noindex {
            candidate.noindex = noindex;
        }
        if let Some(ai_generated) = fields.ai_generated {
            candidate.ai_generated = ai_generated;
        }
        if let Some(ai_assisted) = fields.ai_assisted {
            candidate.ai_assisted = ai_assisted;
        }
        if let Some(revision) = fields.translated_from {
            candidate.translated_from_revision_id = Some(revision);
        }
        if let Some(featured) = fields.featured_media_id {
            candidate.featured_media_id = featured;
        }
        if let Some(og) = fields.og_media_id {
            candidate.og_media_id = og;
        }
        let body = match fields.body {
            Some(body) => body,
            None => serde_json::from_str(&candidate.body).unwrap_or_else(|_| body::empty()),
        };
        let info = self.check_body(tenant, &candidate.kind, &body, problems).await?;
        candidate.body = serde_json::to_string(&body).map_err(Error::internal)?;
        candidate.body_schema_version = body::SCHEMA_VERSION;
        candidate.word_count = info.word_count;
        candidate.reading_time_minutes =
            body::reading_minutes(info.word_count, self.config.words_per_minute);
        candidate.search_key = autoxide_kernel::unstable::search::fold(&format!(
            "{}\n{}\n{}",
            candidate.title, candidate.excerpt, info.plain_text
        ));
        candidate.plain_text = info.plain_text;
        self.check_media(tenant, candidate, &info.media_ids, false, problems).await?;
        let org = crate::permissions::target(tenant, candidate).org;
        self.check_records(tenant, org, &info.records, problems).await
    }
}

impl ContentService {
    /// Thay cả bố cục của trang `id` (bước 67): như sửa thân bài, nhưng thân phải là `layout`.
    pub(crate) async fn replace_layout(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        layout: Value,
        save_revision: bool,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        // Quyền trước, dữ liệu sau: người không có quyền luôn nhận 403, không biết thân sai ở đâu.
        permissions::require_create(principal)?;
        if !layout::is_layout(&layout) {
            return Err(invalid(vec![FieldError::new(
                "layout.type",
                "invalid",
                "must be `layout`",
            )]));
        }
        let fields = EntryFields { body: Some(layout), ..EntryFields::default() };
        self.update(tenant, principal, id, fields, save_revision, expected).await
    }

    /// Sửa từng phần bố cục của trang `id` bằng JSON Patch (RFC 6902): áp lên bản nháp hiện tại
    /// rồi kiểm lại cả trang. Trang còn thân `rich` trống được coi như bố cục trống; thân `rich`
    /// có nội dung thì 409 `content.not_layout` (thay bằng `PUT …/layout` trước).
    pub(crate) async fn patch_layout(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        operations: &[patch::Operation],
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        permissions::require_create(principal)?;
        let current = self.load_checked(tenant, id, None).await?;
        // Quyền trước mọi thứ đọc từ bản nháp (phiên bản, loại thân, kết quả op `test` của patch): không thì người
        // không đọc được mục dò được nội dung của nó qua mã lỗi. `update` kiểm lại khi ghi.
        permissions::require_org(principal, tenant, &current, permissions::Need::Write).await?;
        permissions::require_write(principal, &current)?;
        crate::publishing::check_version(&current, expected)?;
        let body: Value = serde_json::from_str(&current.body).unwrap_or_else(|_| body::empty());
        let body = if layout::is_layout(&body) {
            body
        } else if body == body::empty() {
            layout::empty()
        } else {
            return Err(Error::conflict(
                "content.not_layout",
                "Entry {id} has a rich text body, not a layout; replace it with `PUT /api/v1/content/entries/{id}/layout` first.",
            )
            .with_param("id", id));
        };
        let patched = patch::apply(&body, operations).map_err(|error| invalid(vec![error]))?;
        let fields = EntryFields { body: Some(patched), ..EntryFields::default() };
        // Phiên bản đã đọc ở trên: không ai sửa xen giữa lúc áp patch và lúc ghi.
        self.update(tenant, principal, id, fields, false, Some(current.updated_at)).await
    }
}
