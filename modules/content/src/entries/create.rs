//! Tạo, ghi và đọc bài: create / insert / get / list / published_paths.

use super::*;
use crate::entity::entry_author::EntryAuthorRow;
use crate::entity::entry_term::EntryTermRow;
use crate::entity::schedule::ScheduleRow;
use autoxide_kernel::time::Timestamp;

impl ContentService {
    /// Tạo một mục nháp. Cần `content.write` hoặc `content.write_own` (khi đó trang cha phải là
    /// của mình, và mục luôn mang `ai_generated`). Slug để trống thì sinh từ tiêu đề (trùng thì
    /// thêm `-2`, `-3`…).
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewEntry,
    ) -> Result<Entry, Error> {
        permissions::require_create(principal)?;
        let mut parent_hidden = false;
        if let Some(parent) = input.parent_id {
            // Trang cha không có thì `check_parent` báo bên dưới, cùng các lỗi khác.
            if let Some(row) =
                tenant.db().read().find::<Entry>().filter(Entry::ID.eq(parent)).one().await?
            {
                parent_hidden = !permissions::check_parent_access(principal, tenant, &row).await?;
            }
        }
        let mut problems = Vec::new();
        if parent_hidden {
            // Trang cha ngoài phạm vi đọc của người gọi: báo như không có (không lộ nó tồn tại).
            problems.push(parent_not_found());
        }
        let locale = self.check_locale(
            &self.languages(tenant).await?,
            input.locale.as_deref(),
            "locale",
            &mut problems,
        );
        if input.fields.title.as_deref().is_none_or(|title| title.trim().is_empty()) {
            problems.push(
                FieldError::new("title", "required", "must be 1 to {title_max} characters")
                    .with_param("title_max", TITLE_MAX),
            );
        }
        if input.parent_id.is_some() && input.kind != Kind::Page {
            problems.push(FieldError::new("parent_id", "not_allowed", "only pages have a parent"));
        }
        // Mục của loại tự định nghĩa: loại phải có và đang bật; slug không trùng trong loại.
        let content_type = match (input.kind, input.type_id) {
            (Kind::Custom, Some(type_id)) => {
                use crate::entity::content_type::ContentTypeRow;
                let found = tenant
                    .db()
                    .read()
                    .find::<ContentTypeRow>()
                    .filter(ContentTypeRow::ID.eq(type_id))
                    .one()
                    .await?
                    .filter(|row| row.active);
                if found.is_none() {
                    problems.push(FieldError::new(
                        "type_id",
                        "not_found",
                        "is not an active content type",
                    ));
                }
                found
            }
            (Kind::Custom, None) => {
                problems.push(FieldError::new(
                    "type_id",
                    "required",
                    "entries of kind `custom` need a content type",
                ));
                None
            }
            (_, Some(_)) => {
                problems.push(FieldError::new(
                    "type_id",
                    "not_allowed",
                    "only entries of kind `custom` have a content type",
                ));
                None
            }
            (_, None) => None,
        };
        let id = Uuid::now_v7();
        let now = now();
        let mut candidate =
            blank(tenant, id, input.kind, &locale, input.parent_id, principal.user_id(), now);
        candidate.created_by_api_key_id = principal.credential_id();
        if let Some(row) = &content_type {
            candidate.type_id = Some(row.id);
            candidate.parent_key = row.id;
        }
        let field_target = content_type.as_ref().map_or_else(
            || crate::resource::ENTRY.to_owned(),
            |row| crate::types::field_target(&row.key),
        );
        // Nút: người tạo nêu, hay nút duy nhất họ viết được (bước 34). Kiểm phạm vi trong `insert`.
        let writer = if permissions::holds(principal, &permissions::CONTENT_WRITE) {
            &permissions::CONTENT_WRITE
        } else {
            &permissions::CONTENT_WRITE_OWN
        };
        let org = match input.org_id {
            Some(org) => Ok(autoxide_kernel::tenancy::OrgId::from_uuid(org)),
            None => principal.default_unit(writer),
        };
        match org {
            Ok(org) => candidate.org_id = Some(org.as_uuid()),
            // Làm ở nhiều nút: báo cùng các lỗi dữ liệu khác (một lần), không dừng ở đây.
            Err(error) if error.code() == "org_required" => problems.push(FieldError::new(
                "org_id",
                "required",
                "you work in several organization units: choose the unit of the entry",
            )),
            Err(error) => return Err(error),
        }
        let auto_slug = input.fields.slug.is_none();
        let mut fields = input.fields;
        let custom = fields.custom_fields.take();
        candidate.custom_fields = self
            .custom_values(tenant, &field_target, custom.as_ref(), None, true, &mut problems)
            .await?;
        self.apply(tenant, &mut candidate, fields, &mut problems).await?;
        mark_agent_written(principal, &mut candidate);
        if let Some(parent) = input.parent_id.filter(|_| !parent_hidden) {
            self.check_parent(&tenant.db().read(), tenant, &candidate, parent, &mut problems)
                .await?;
        }
        if !problems.is_empty() {
            return Err(invalid(problems));
        }
        self.insert(tenant, principal, candidate, auto_slug, None).await
    }

    /// Ghi `candidate` (đã kiểm) cùng revision `initial` và event. Slug tự sinh mà trùng
    /// (kể cả do một request khác vừa lấy) thì thử hậu tố kế tiếp.
    pub(crate) async fn insert(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mut candidate: Entry,
        auto_slug: bool,
        source: Option<Uuid>,
    ) -> Result<Entry, Error> {
        let base = candidate.slug.clone();
        let field_target = self.entry_field_target(tenant, &candidate).await?;
        for _ in 0..SLUG_ATTEMPTS {
            let transaction = tenant.db().begin_write().await?;
            if candidate.parent_id.is_some() {
                // Khoá cây của ngôn ngữ (cùng khoá với xoá, chuyển, đăng; trước khoá nút như các lệnh đó) để kiểm lại
                // trang cha trong transaction bên dưới.
                crate::publishing::paths::lock_tree(&transaction, tenant, &candidate.locale)
                    .await?;
            }
            // Nút của mục mới phải trong phạm vi viết của người tạo, và đang hoạt động (bước 34).
            permissions::require_write_in(
                principal,
                &transaction,
                tenant,
                &candidate,
                permissions::Need::Write,
            )
            .await?;
            if let Some(parent) = candidate.parent_id {
                // Cây đã khoá: không tạo được trang con dưới một trang đang bị xoá, và độ sâu tính trên cây hiện tại
                // (một lệnh `move` vừa xong có thể đã đổi nó; bản dịch lấy cha trong ngôn ngữ khác, có thể đã sâu hơn).
                let mut problems = Vec::new();
                self.check_parent(&transaction, tenant, &candidate, parent, &mut problems).await?;
                if !problems.is_empty() {
                    transaction.rollback().await?;
                    return Err(invalid(problems));
                }
                if !lock(&transaction, parent).await? {
                    return Err(invalid(vec![FieldError::new(
                        "parent_id",
                        "not_found",
                        "no page has this id",
                    )]));
                }
            }
            if auto_slug {
                candidate.slug = free_slug(&transaction, &candidate, &base).await?;
            } else if slug_taken(&transaction, &candidate).await? {
                return Err(slug_conflict(&candidate.slug));
            }
            let inserted = transaction.insert(candidate.clone()).exec().await;
            let entry = match inserted {
                Ok(_) => candidate.clone(),
                Err(error) if autoxide_kernel::db::is_unique_violation(&error) => {
                    transaction.rollback().await?;
                    if self.translation_taken(tenant, &candidate).await? {
                        return Err(Error::conflict(
                            "content.translation_exists",
                            "This entry already has a translation in `{locale}`.",
                        )
                        .with_param("locale", &candidate.locale));
                    }
                    if !auto_slug {
                        return Err(slug_conflict(&candidate.slug));
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            if let Some(values) = stored_custom(&entry) {
                self.custom_fields
                    .write_index(&transaction, tenant, "content", &field_target, entry.id, &values)
                    .await?;
            }
            revisions::record(
                &transaction,
                tenant,
                &entry,
                Reason::Initial,
                Some(principal.user_id()),
                entry.created_at,
            )
            .await?;
            let after = EntrySnapshot { translation_of: source, ..summary(&entry) };
            self.enqueue_index(tenant, &transaction, entry.id).await?;
            let event = events::EntryCreated(Change::created(after));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::from(principal),
                    events::entry_subject(entry.id),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            tracing::info!(entry_id = %entry.id, kind = %entry.kind, "content entry created");
            return Ok(entry);
        }
        Err(Error::conflict("content.slug_taken", "Could not find a free slug; give one yourself."))
    }

    /// Mục `id`. Cần `content.read`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Entry, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        let entry = tenant
            .db()
            .read()
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(id))?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Read).await?;
        Ok(entry)
    }

    /// Một trang mục theo bộ lọc. Cần `content.read`.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &EntryFilter,
        page: &PageRequest,
    ) -> Result<Page<Entry>, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        // Theo nút (bước 34): chỉ mục trong phạm vi `content.read`; `own` = mục mình tạo.
        let scope = principal.scope(&CONTENT_READ, Entry::ORG_ID, Some(Entry::CREATED_BY))?;
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<Entry>().filter(scope);
        if let Some(org) = filter.owner_org {
            select = select.filter(Entry::ORG_ID.eq(Some(org)));
        }
        if let Some(org) = filter.site {
            let site = autoxide_kernel::unstable::tenancy::Site::of(
                tenant,
                autoxide_kernel::tenancy::OrgId::from_uuid(org),
            )
            .await?;
            select = select.filter(Entry::ORG_ID.is_in(site.lineage_ids().into_iter().map(Some)));
        }
        if let Some(kind) = filter.kind {
            select = select.filter(Entry::KIND.eq(kind.as_str().to_owned()));
        }
        if let Some(type_id) = filter.type_id {
            select = select.filter(Entry::TYPE_ID.eq(Some(type_id)));
        }
        if let Some(locale) = &filter.locale {
            select = select.filter(Entry::LOCALE.eq(locale.clone()));
        }
        if let Some(status) = filter.status {
            select = select.filter(Entry::STATUS.eq(status.as_str().to_owned()));
        }
        select = match filter.parent {
            ParentFilter::Any => select,
            ParentFilter::Root => select.filter(Entry::PARENT_KEY.eq(ROOT)),
            ParentFilter::Id(id) => select.filter(Entry::PARENT_KEY.eq(id)),
        };
        if let Some(search) = filter.search.as_deref().filter(|search| !search.trim().is_empty()) {
            select = select.filter(
                Entry::SEARCH_KEY.contains(&autoxide_kernel::unstable::search::fold(search)),
            );
        }
        if let Some(group) = filter.translation_group_id {
            select = select.filter(Entry::TRANSLATION_GROUP_ID.eq(group));
        }
        if let Some(term) = filter.term_id {
            let linked = read.sub(EntryTermRow::ENTRY_ID).filter(EntryTermRow::TERM_ID.eq(term));
            select = select.filter(Entry::ID.in_sub(linked));
        }
        if let Some(author) = filter.author_id {
            let linked =
                read.sub(EntryAuthorRow::ENTRY_ID).filter(EntryAuthorRow::AUTHOR_ID.eq(author));
            select = select.filter(Entry::ID.in_sub(linked));
        }
        select = match filter.review_requested {
            Some(true) => select.filter(Entry::REVIEW_REQUESTED_AT.is_not_null()),
            Some(false) => select.filter(Entry::REVIEW_REQUESTED_AT.is_null()),
            None => select,
        };
        if let Some(scheduled) = filter.scheduled {
            let waiting = read
                .sub(ScheduleRow::ENTRY_ID)
                .filter(ScheduleRow::STATUS.eq("scheduled".to_owned()));
            let pending = Entry::ID.in_sub(waiting);
            select = select.filter(if scheduled { pending } else { !pending });
        }
        if let Some(creator) = filter.created_by {
            select = select.filter(Entry::CREATED_BY.eq(Some(creator)));
        }
        if let Some(ai) = filter.ai_generated {
            select = select.filter(Entry::AI_GENERATED.eq(ai));
        }
        for (key, value) in &filter.custom {
            let condition = self
                .custom_fields
                .cond(tenant, "content", crate::resource::ENTRY, Entry::ID, key, value)
                .await?;
            select = select.filter(condition);
        }
        if !filter.tags_any.is_empty() || !filter.tags_all.is_empty() {
            select = select.filter(autoxide_kernel::unstable::tags::TagIndex.cond(
                tenant,
                crate::resource::ENTRY,
                Entry::ID,
                &filter.tags_any,
                &filter.tags_all,
            ));
        }
        if let Some(missing) = &filter.missing_locale {
            // Nhóm bản dịch đã có mục bằng ngôn ngữ đó thì loại; mục chính nó bằng ngôn ngữ đó
            // cũng bị loại theo (cùng nhóm).
            let translated =
                read.sub(Entry::TRANSLATION_GROUP_ID).filter(Entry::LOCALE.eq(missing.clone()));
            select = select.filter(!Entry::TRANSLATION_GROUP_ID.in_sub(translated));
        }
        match filter.sort {
            EntrySort::CreatedAt => select.page(Entry::ID, page).await,
            EntrySort::UpdatedAt => {
                select.page_by(Entry::UPDATED_AT, |row| row.updated_at, Entry::ID, page).await
            }
        }
    }

    /// Đường dẫn và lúc đăng của bản công khai của từng mục trong `ids` (một câu cho cả trang).
    pub(crate) async fn published_paths(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, (String, Timestamp)>, Error> {
        if ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        use crate::publishing::Published;
        let rows: Vec<(Uuid, String, Timestamp)> = tenant
            .db()
            .read()
            .find::<Published>()
            .filter(Published::ENTRY_ID.is_in(ids.iter().copied()))
            .select((Published::ENTRY_ID, Published::PATH, Published::PUBLISHED_AT))
            .all()
            .await?;
        Ok(rows.into_iter().map(|(id, path, at)| (id, (path, at))).collect())
    }
}
