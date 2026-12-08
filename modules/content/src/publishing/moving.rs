//! Chuyển trang sang cha khác: đường dẫn công khai của nó và cây con đổi theo, kèm chuyển hướng.

// Cùng các `use` của `publishing.rs` (module cha).
use super::*;

impl ContentService {
    /// Chuyển trang `id` sang cha `parent` (`None`: gốc). Có hiệu lực ngay cho cả nháp lẫn
    /// bản công khai: đường dẫn của nó và mọi trang con đổi, kèm chuyển hướng từ đường dẫn cũ.
    /// Cần `content.write` (hay `content.write_own` trên trang của mình), và `content.publish`
    /// nếu trang đang công khai.
    pub(crate) async fn move_page(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        permissions::require_create(principal)?;
        let entry = self.load_checked(tenant, id, None).await?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Write).await?;
        permissions::require_write(principal, &entry)?;
        check_version(&entry, expected)?;
        if entry.kind != Kind::Page.as_str() {
            return Err(invalid(vec![FieldError::new(
                "parent_id",
                "not_allowed",
                "only pages have a parent",
            )]));
        }
        if Status::of(&entry) == Status::Published {
            // Đổi đường dẫn công khai: quyền đăng ở nút của trang.
            principal.may_attempt(&CONTENT_PUBLISH)?;
            permissions::require_org(principal, tenant, &entry, permissions::Need::Publish).await?;
        }
        let now = now();
        let by = Some(principal.user_id());
        let transaction = tenant.db().begin_write().await?;
        paths::lock_tree(&transaction, tenant, &entry.locale).await?;
        let current = self.reload(&transaction, id, expected.unwrap_or(entry.updated_at)).await?;
        // Kiểm lại luật ghi trong transaction (khoá nút, bản mới nhất; kiểm trên kết nối đọc có thể trễ).
        permissions::require_write_in(
            principal,
            &transaction,
            tenant,
            &current,
            permissions::Need::Write,
        )
        .await?;
        if Status::of(&current) == Status::Published {
            permissions::require_write_in(
                principal,
                &transaction,
                tenant,
                &current,
                permissions::Need::Publish,
            )
            .await?;
        }
        if let Some(parent) = parent {
            if let Some(row) =
                transaction.find::<Entry>().filter(Entry::ID.eq(parent)).one().await?
                && !permissions::check_parent_access(principal, tenant, &row).await?
            {
                return Err(invalid(vec![crate::entries::parent_not_found()]));
            }
            if crate::entries::depth(&transaction, parent).await.is_ok()
                && self.is_ancestor(&transaction, id, parent).await?
            {
                return Err(Error::conflict(
                    "content.tree_cycle",
                    "A page cannot move under itself or one of its subpages.",
                ));
            }
            let mut problems = Vec::new();
            self.check_parent(&transaction, tenant, &current, parent, &mut problems).await?;
            if !problems.is_empty() {
                return Err(invalid(problems));
            }
        }
        let mut after = current.clone();
        after.parent_id = parent;
        after.parent_key = parent.unwrap_or(ROOT);
        after.updated_at = now;
        let after = self.save_state(&transaction, &current, &after).await?;

        let mut moved = Vec::new();
        let mut path = None;
        if let Some(old) =
            transaction.find::<Published>().filter(Published::ENTRY_ID.eq(id)).one().await?
        {
            // Đường dẫn công khai mới tính từ slug ĐÃ ĐĂNG: slug của nháp chỉ ra ngoài khi đăng.
            let mut moved_entry = after.clone();
            moved_entry.slug.clone_from(&old.slug);
            let new = paths::path_of(&transaction, &moved_entry, &self.config.post_path_prefix)
                .await?
                .map_err(|()| parent_not_published())?;
            if paths::path_used(&transaction, after.org_id, &after.locale, &new, id).await? {
                return Err(path_taken(&new));
            }
            transaction
                .update::<Published>()
                .set(Published::PARENT_ID, parent)
                .set(Published::PATH, new.clone())
                .set(Published::UPDATED_AT, now)
                .filter(Published::ENTRY_ID.eq(id))
                .exec()
                .await
                .map_err(|error| unique_path(error, &new))?;
            if old.path != new {
                moved.push((id, old.path.clone(), new.clone()));
                moved.extend(
                    paths::repath_descendants(&transaction, id, &old.path, &new, now).await?,
                );
                paths::redirect_moved(&transaction, tenant, &after.locale, &moved, by, now).await?;
            }
            path = Some(new);
        }
        let change = EntryChange {
            before: Some(summary(&current)),
            after: Some(summary(&after)),
            published: path.as_ref().map(|path| published_payload(&after, Some(path), &moved)),
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(id),
                &events::EntryMoved(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Trang `ancestor` có phải `id` hay tổ tiên của `id` không (đi ngược lên từ `id`).
    async fn is_ancestor(
        &self,
        connection: &impl Handle<Access = InTenant>,
        ancestor: Uuid,
        id: Uuid,
    ) -> Result<bool, Error> {
        let mut current = Some(id);
        for _ in 0..100 {
            let Some(id) = current else { return Ok(false) };
            if id == ancestor {
                return Ok(true);
            }
            current = connection
                .find::<Entry>()
                .filter(Entry::ID.eq(id))
                .select((Entry::PARENT_ID,))
                .all()
                .await?
                .into_iter()
                .next()
                .and_then(|(parent,)| parent);
        }
        Err(Error::internal("the page tree is deeper than expected; it may contain a cycle"))
    }
}
