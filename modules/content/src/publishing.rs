//! Đăng, gỡ, lưu trữ, xoá, chuyển trang. Mỗi việc một transaction, mở đầu
//! bằng khoá cây của ngôn ngữ (`paths::lock_tree`), và kiểm phiên bản (`If-Match`) ngay trong
//! câu `UPDATE` của mục: hai lệnh cùng phiên bản thì một bên nhận 412.

pub(crate) mod blocks;
pub(crate) mod paths;
pub(crate) mod preview;
pub(crate) mod reading;
pub(crate) mod redirects;
pub(crate) mod schedules;
pub(crate) mod words;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::Value;
use uuid::Uuid;

use crate::entity::ROOT;
use crate::entity::entry_author::EntryAuthorRow;
use crate::entity::entry_term::EntryTermRow;
use crate::entity::published::PublishedRow;
use crate::entity::redirect::RedirectRow;
use crate::entity::revision::RevisionRow;
use crate::entity::schedule::ScheduleRow;
use crate::entries::body;
use crate::entries::revisions::{self, Reason};
use crate::entries::{Entry, Kind, Status, changed_columns, summary};
use crate::events::{self, EntryChange, MovedSubpage, PublishedChange};
use crate::permissions::{self, CONTENT_DELETE, CONTENT_PUBLISH};
use crate::publishing::paths::{Generated, Moved};
use crate::publishing::schedules::Action;
use crate::service::{ContentService, entry_not_found, invalid, now};

/// Bản công khai của một mục.
pub(crate) type Published = PublishedRow;

/// Ai đăng, lúc nào, với ngày hiển thị nào, và ai xác nhận đã duyệt nội dung do AI tạo.
pub(crate) struct PublishStamp {
    /// Ngày hiển thị; `None`: giữ ngày cũ, hay `now` khi đăng lần đầu.
    pub published_at: Option<Timestamp>,
    pub now: Timestamp,
    pub by: Option<Uuid>,
    pub ai_reviewed_by: Option<Uuid>,
}

impl ContentService {
    /// Đăng bản nháp hiện tại của mục `id`. Cần `content.publish`, hoặc `content.publish_own`
    /// trên mục của mình. `published_at`: ngày hiển thị (mặc định: giữ ngày cũ, hay bây giờ nếu
    /// đăng lần đầu). `ai_reviewed`: người đăng xác nhận đã duyệt nội dung do AI tạo — chỉ một
    /// người (phiên đăng nhập) xác nhận được, API key thì bị từ chối.
    ///
    /// Người chỉ có `content.publish_own` bị giới hạn thêm: không đăng lại mục một biên tập viên
    /// đã lưu trữ (`content.archived`), không tự đặt `published_at` (đặt ngày tương lai hay quá
    /// khứ là việc của biên tập viên), không đăng vào địa chỉ đang có chuyển hướng làm tay
    /// (`content.path_has_redirect`: bản công khai sẽ che chuyển hướng đó).
    pub(crate) async fn publish(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
        published_at: Option<Timestamp>,
        ai_reviewed: bool,
    ) -> Result<Entry, Error> {
        permissions::require_some_publish(principal)?;
        if ai_reviewed && !principal.is_session() {
            return Err(Error::forbidden(
                "content.ai_review_requires_human",
                "Only a person signed in (not an API key) can confirm that AI-generated content was reviewed.",
            ));
        }
        // Quyền trước, phiên bản sau: người không có quyền không biết được mục có đổi hay không.
        let entry = self.load_checked(tenant, id, None).await?;
        permissions::require_publish(principal, &entry)?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Publish).await?;
        let own_only = permissions::publish_own_only(principal);
        if own_only {
            if Status::of(&entry) == Status::Archived {
                return Err(Error::forbidden(
                    "content.archived",
                    "An editor archived this entry; with `content.publish_own` you cannot publish it again. Ask someone with `content.publish`.",
                ));
            }
            if published_at.is_some() {
                return Err(invalid(vec![FieldError::new(
                    "published_at",
                    "not_allowed",
                    "setting the publication date needs `content.publish`; leave it out and the server uses the current time",
                )]));
            }
        }
        check_version(&entry, expected)?;
        // Ảnh phải tồn tại và công khai; hỏi `media` TRƯỚC transaction.
        self.check_publishable(tenant, &entry).await?;
        let now = now();
        let by = Some(principal.user_id());
        let transaction = tenant.db().begin_write().await?;
        paths::lock_tree(&transaction, tenant, &entry.locale).await?;
        let current = self.reload(&transaction, id, expected.unwrap_or(entry.updated_at)).await?;
        if own_only
            && let Ok(path) =
                paths::path_of(&transaction, &current, &self.config.post_path_prefix).await?
            && paths::manual_redirect_at(&transaction, &current.locale, &path).await?
        {
            // `resolve` xem bản công khai trước chuyển hướng: đăng ở đây sẽ lặng lẽ vô hiệu một
            // chuyển hướng biên tập viên đặt. Chỉ người có `content.publish` được quyết điều đó.
            return Err(Error::conflict(
                "content.path_has_redirect",
                "A redirect made by an editor is at `{path}`; publishing here would hide it. Change the slug, or ask someone with `content.publish`.",
            )
            .with_param("path", &path));
        }
        let revision =
            revisions::record(&transaction, tenant, &current, Reason::Published, by, now).await?;
        let reviewed_by = (ai_reviewed && current.ai_generated).then(|| principal.user_id());
        let (path, moved) = self
            .put_published(
                tenant,
                &transaction,
                &current,
                revision.id,
                PublishStamp { published_at, now, by, ai_reviewed_by: reviewed_by },
            )
            .await?;
        let mut after = current.clone();
        after.status = Status::Published.as_str().to_owned();
        after.has_unpublished_changes = false;
        // Đã đăng thì không còn chờ duyệt.
        after.review_requested_at = None;
        after.review_requested_by = None;
        after.updated_at = now;
        let after = self.save_state(&transaction, &current, &after).await?;
        let change = EntryChange {
            before: Some(summary(&current)),
            after: Some(summary(&after)),
            published: Some(published_payload(&after, Some(&path), &moved)),
        };
        self.enqueue_index(tenant, &transaction, id).await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(id),
                &events::EntryPublished(change),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %id, path, "content entry published");
        Ok(after)
    }

    /// Gỡ mục `id`: không còn công khai (đường dẫn trả 404), trở lại nháp; đăng lại được.
    /// Cần `content.publish`.
    pub(crate) async fn unpublish(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        self.take_down(tenant, principal, id, expected, Status::Draft).await
    }

    /// Lưu trữ mục `id`: gỡ và ghi "đã gỡ" (410) ở đường dẫn của nó. Cần `content.publish`.
    pub(crate) async fn archive(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        self.take_down(tenant, principal, id, expected, Status::Archived).await
    }

    /// Đưa mục đã lưu trữ `id` về nháp — "Hoàn tác" của lưu trữ (bước 52). Đường dẫn cũ vẫn trả
    /// 410 cho tới khi đăng lại (đăng thẳng từ lưu trữ cũng được). Cần `content.publish`, như lưu trữ.
    pub(crate) async fn unarchive(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        principal.require(&CONTENT_PUBLISH)?;
        let entry = self.load_checked(tenant, id, None).await?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Publish).await?;
        check_version(&entry, expected)?;
        if Status::of(&entry) != Status::Archived {
            return Err(Error::conflict("content.not_archived", "The entry is not archived."));
        }
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        let current = self.reload(&transaction, id, expected.unwrap_or(entry.updated_at)).await?;
        if Status::of(&current) != Status::Archived {
            transaction.rollback().await?;
            return Err(Error::conflict("content.not_archived", "The entry is not archived."));
        }
        let mut after = current.clone();
        after.status = Status::Draft.as_str().to_owned();
        after.updated_at = now;
        let after = self.save_state(&transaction, &current, &after).await?;
        let change = Change::updated(summary(&current), summary(&after));
        self.enqueue_index(tenant, &transaction, id).await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(id),
                &events::EntryUnarchived(change),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %id, "content entry unarchived");
        Ok(after)
    }

    async fn take_down(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
        to: Status,
    ) -> Result<Entry, Error> {
        // Gỡ: `content.publish`, hay `content.publish_own` trên mục của mình. Lưu trữ (410, gỡ
        // hẳn) chỉ `content.publish`.
        if to == Status::Draft {
            permissions::require_some_publish(principal)?;
        } else {
            principal.require(&CONTENT_PUBLISH)?;
        }
        let entry = self.load_checked(tenant, id, None).await?;
        if to == Status::Draft {
            permissions::require_publish(principal, &entry)?;
        }
        // Gỡ hay lưu trữ: quyền đăng phải phủ nút của mục (như bỏ lưu trữ), không chỉ "có ở đâu đó".
        permissions::require_org(principal, tenant, &entry, permissions::Need::Publish).await?;
        check_version(&entry, expected)?;
        if to == Status::Draft && Status::of(&entry) != Status::Published {
            return Err(Error::conflict("content.not_published", "The entry is not published."));
        }
        let now = now();
        let by = Some(principal.user_id());
        let transaction = tenant.db().begin_write().await?;
        paths::lock_tree(&transaction, tenant, &entry.locale).await?;
        let current = self.reload(&transaction, id, expected.unwrap_or(entry.updated_at)).await?;
        let removed = self
            .remove_published(tenant, &transaction, &current, to == Status::Archived, by, now)
            .await?;
        if to == Status::Draft {
            revisions::record(&transaction, tenant, &current, Reason::Unpublished, by, now).await?;
        }
        // Lịch đăng đang chờ sẽ đăng lại mục vừa gỡ: huỷ. Lưu trữ thì lịch gỡ cũng vô nghĩa.
        let actions: &[Action] = if to == Status::Archived {
            &[Action::Publish, Action::Unpublish]
        } else {
            &[Action::Publish]
        };
        self.cancel_pending_schedules(
            tenant,
            &transaction,
            Actor::from(principal),
            id,
            current.org_id,
            actions,
        )
        .await?;
        let mut after = current.clone();
        after.status = to.as_str().to_owned();
        after.has_unpublished_changes = false;
        after.updated_at = now;
        let after = self.save_state(&transaction, &current, &after).await?;
        let stale: Vec<Moved> =
            removed.iter().map(|path| (id, path.clone(), String::new())).collect();
        let change = EntryChange {
            before: Some(summary(&current)),
            after: Some(summary(&after)),
            published: removed.as_ref().map(|_| published_payload(&after, None, &stale)),
        };
        self.enqueue_index(tenant, &transaction, id).await?;
        let actor = Actor::from(principal);
        let subject = events::entry_subject(id);
        if to == Status::Archived {
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::EntryArchived(change))
                .await?;
        } else {
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::EntryUnpublished(change))
                .await?;
        }
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá hẳn mục `id` (chỉ khi không còn trang con); đang công khai thì đường dẫn trả 410.
    /// Cần `content.delete` (tách khỏi `content.publish`).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.require(&CONTENT_DELETE)?;
        let entry = self.load_checked(tenant, id, expected).await?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Delete).await?;
        let now = now();
        let by = Some(principal.user_id());
        let transaction = tenant.db().begin_write().await?;
        paths::lock_tree(&transaction, tenant, &entry.locale).await?;
        let current = self.reload(&transaction, id, expected.unwrap_or(entry.updated_at)).await?;
        let children = transaction.find::<Entry>().filter(Entry::PARENT_KEY.eq(id)).count().await?;
        if children > 0 {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "content.page_has_children",
                "The page still has {count} subpages. Move or delete them first.",
            )
            .with_param("count", children));
        }
        let removed = self.remove_published(tenant, &transaction, &current, true, by, now).await?;
        transaction.delete::<Entry>().filter(Entry::ID.eq(id)).exec().await?;
        transaction.delete::<RevisionRow>().filter(RevisionRow::ENTRY_ID.eq(id)).exec().await?;
        transaction.delete::<ScheduleRow>().filter(ScheduleRow::ENTRY_ID.eq(id)).exec().await?;
        transaction.delete::<EntryTermRow>().filter(EntryTermRow::ENTRY_ID.eq(id)).exec().await?;
        transaction
            .delete::<EntryAuthorRow>()
            .filter(EntryAuthorRow::ENTRY_ID.eq(id))
            .exec()
            .await?;
        // Chuyển hướng trỏ tới mục này: đích không còn, thành "đã gỡ".
        transaction
            .update::<RedirectRow>()
            .set(RedirectRow::TO_ENTRY_ID, None)
            .set(RedirectRow::STATUS_CODE, 410)
            .set(RedirectRow::SOURCE, "gone".to_owned())
            .set(RedirectRow::UPDATED_AT, now)
            .filter(RedirectRow::TO_ENTRY_ID.eq(Some(id)))
            .exec()
            .await?;
        let stale: Vec<Moved> =
            removed.iter().map(|path| (id, path.clone(), String::new())).collect();
        let change = EntryChange {
            before: Some(summary(&current)),
            after: None,
            published: removed.as_ref().map(|_| published_payload(&current, None, &stale)),
        };
        self.enqueue_index(tenant, &transaction, id).await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(id),
                &events::EntryDeleted(change),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %id, "content entry deleted");
        Ok(())
    }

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
        permissions::require_write(principal, &entry)?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Write).await?;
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
            principal.require(&CONTENT_PUBLISH)?;
            permissions::require_org(principal, tenant, &entry, permissions::Need::Publish).await?;
        }
        let now = now();
        let by = Some(principal.user_id());
        let transaction = tenant.db().begin_write().await?;
        paths::lock_tree(&transaction, tenant, &entry.locale).await?;
        let current = self.reload(&transaction, id, expected.unwrap_or(entry.updated_at)).await?;
        if let Some(parent) = parent {
            if let Some(row) =
                transaction.find::<Entry>().filter(Entry::ID.eq(parent)).one().await?
            {
                permissions::require_parent(principal, &row)?;
                if !permissions::parent_visible(principal, tenant, &row).await? {
                    return Err(invalid(vec![crate::entries::parent_not_found()]));
                }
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

    /// Chép phiên bản `version` (thường là bản nháp) của mục sang bản công khai, trong
    /// `transaction` (đã khoá cây). Trả đường dẫn mới và các đường dẫn đã đổi.
    pub(crate) async fn put_published(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        version: &Entry,
        revision_id: Uuid,
        stamp: PublishStamp,
    ) -> Result<(String, Vec<Moved>), Error> {
        let PublishStamp { published_at, now, by, ai_reviewed_by } = stamp;
        let path = paths::path_of(transaction, version, &self.config.post_path_prefix)
            .await?
            .map_err(|()| parent_not_published())?;
        if paths::path_used(transaction, version.org_id, &version.locale, &path, version.id).await?
        {
            return Err(path_taken(&path));
        }
        let old = transaction
            .find::<Published>()
            .filter(Published::ENTRY_ID.eq(version.id))
            .one()
            .await?;
        let row = Published {
            entry_id: version.id,
            tenant_id: tenant.id().into(),
            org_id: version.org_id,
            kind: version.kind.clone(),
            type_id: version.type_id,
            locale: version.locale.clone(),
            translation_group_id: version.translation_group_id,
            parent_id: version.parent_id,
            revision_id,
            path: path.clone(),
            title: version.title.clone(),
            slug: version.slug.clone(),
            excerpt: version.excerpt.clone(),
            body: version.body.clone(),
            body_schema_version: version.body_schema_version,
            plain_text: version.plain_text.clone(),
            search_key: version.search_key.clone(),
            word_count: version.word_count,
            reading_time_minutes: version.reading_time_minutes,
            featured_media_id: version.featured_media_id,
            featured_media_alt: version.featured_media_alt.clone(),
            meta_title: version.meta_title.clone(),
            meta_description: version.meta_description.clone(),
            og_media_id: version.og_media_id,
            canonical_url: version.canonical_url.clone(),
            noindex: version.noindex,
            ai_generated: version.ai_generated,
            ai_assisted: version.ai_assisted,
            restricted_at: version.restricted_at,
            ai_reviewed_by,
            ai_reviewed_at: ai_reviewed_by.map(|_| now),
            published_at: published_at.or(old.as_ref().map(|old| old.published_at)).unwrap_or(now),
            first_published_at: old.as_ref().map_or(now, |old| old.first_published_at),
            content_modified_at: now,
            updated_at: now,
            custom_fields: version.custom_fields.clone(),
        };
        let mut moved = Vec::new();
        // Có bản cũ: mọi cột đổi theo phiên bản mới, khoá chính (`tenant_id`, `entry_id`) giữ nguyên.
        transaction
            .insert(row)
            .on_conflict_update(
                [Published::TENANT_ID.key(), Published::ENTRY_ID.key()],
                [
                    Published::ORG_ID.updated(),
                    Published::KIND.updated(),
                    Published::TYPE_ID.updated(),
                    Published::LOCALE.updated(),
                    Published::TRANSLATION_GROUP_ID.updated(),
                    Published::PARENT_ID.updated(),
                    Published::REVISION_ID.updated(),
                    Published::PATH.updated(),
                    Published::TITLE.updated(),
                    Published::SLUG.updated(),
                    Published::EXCERPT.updated(),
                    Published::BODY.updated(),
                    Published::BODY_SCHEMA_VERSION.updated(),
                    Published::PLAIN_TEXT.updated(),
                    Published::SEARCH_KEY.updated(),
                    Published::WORD_COUNT.updated(),
                    Published::READING_TIME_MINUTES.updated(),
                    Published::FEATURED_MEDIA_ID.updated(),
                    Published::FEATURED_MEDIA_ALT.updated(),
                    Published::META_TITLE.updated(),
                    Published::META_DESCRIPTION.updated(),
                    Published::OG_MEDIA_ID.updated(),
                    Published::CANONICAL_URL.updated(),
                    Published::NOINDEX.updated(),
                    Published::AI_GENERATED.updated(),
                    Published::AI_ASSISTED.updated(),
                    Published::RESTRICTED_AT.updated(),
                    Published::AI_REVIEWED_BY.updated(),
                    Published::AI_REVIEWED_AT.updated(),
                    Published::PUBLISHED_AT.updated(),
                    Published::FIRST_PUBLISHED_AT.updated(),
                    Published::CONTENT_MODIFIED_AT.updated(),
                    Published::UPDATED_AT.updated(),
                    Published::CUSTOM_FIELDS.updated(),
                ],
            )
            .exec()
            .await
            .map_err(|error| unique_path(error, &path))?;
        if let Some(old) = &old
            && old.path != path
        {
            moved.push((version.id, old.path.clone(), path.clone()));
            moved.extend(
                paths::repath_descendants(transaction, version.id, &old.path, &path, now).await?,
            );
        }
        // Chỉ mục từ của bản công khai (PT-15): cùng transaction với bản đăng.
        words::write(transaction, tenant, version.id, &version.locale, &version.search_key).await?;
        paths::clear_automatic(transaction, &version.locale, &path).await?;
        paths::redirect_moved(transaction, tenant, &version.locale, &moved, by, now).await?;
        if let Some(type_id) = version.type_id {
            self.write_published_index(
                transaction,
                tenant,
                type_id,
                version.id,
                version.custom_fields.as_deref(),
            )
            .await?;
        }
        Ok((path, moved))
    }

    /// Bỏ bản công khai của `entry` (nếu có); `gone`: ghi 410 ở đường dẫn của nó. Không cho
    /// gỡ trang còn trang con đang công khai. Trả đường dẫn đã bỏ.
    pub(crate) async fn remove_published(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        entry: &Entry,
        gone: bool,
        by: Option<Uuid>,
        now: Timestamp,
    ) -> Result<Option<String>, Error> {
        let Some(old) =
            transaction.find::<Published>().filter(Published::ENTRY_ID.eq(entry.id)).one().await?
        else {
            return Ok(None);
        };
        let children = transaction
            .find::<Published>()
            .filter(Published::PARENT_ID.eq(Some(entry.id)))
            .count()
            .await?;
        if children > 0 {
            return Err(Error::conflict(
                "content.page_has_published_children",
                "The page has {count} published subpages. Take them down or move them first.",
            )
            .with_param("count", children));
        }
        transaction.delete::<Published>().filter(Published::ENTRY_ID.eq(entry.id)).exec().await?;
        words::remove(transaction, entry.id).await?;
        if old.type_id.is_some() {
            self.remove_published_index(transaction, tenant, entry.id).await?;
        }
        if gone {
            let row = Generated {
                locale: &entry.locale,
                from: &old.path,
                to_entry: None,
                status: 410,
                source: "gone",
                by,
                at: now,
            };
            paths::put_redirect(transaction, tenant, row).await?;
        }
        Ok(Some(old.path))
    }

    /// Ảnh của mục phải tồn tại và công khai; thân bài phải hợp lệ.
    pub(crate) async fn check_publishable(
        &self,
        tenant: &TenantContext,
        entry: &Entry,
    ) -> Result<(), Error> {
        let body: Value = serde_json::from_str(&entry.body).unwrap_or_else(|_| body::empty());
        let mut problems = Vec::new();
        let info = self.check_body(tenant, &entry.kind, &body, &mut problems).await?;
        self.check_media(tenant, entry, &info.media_ids, true, &mut problems).await?;
        self.check_records(tenant, &info.records, &mut problems).await?;
        if problems.is_empty() { Ok(()) } else { Err(invalid(problems)) }
    }

    /// Đọc mục `id`, kiểm phiên bản người gọi đã đọc (412 nếu khác).
    pub(crate) async fn load_checked(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        let entry = tenant
            .db()
            .read()
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(id))?;
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        Ok(entry)
    }

    /// Đọc lại mục trong `transaction`; đã đổi khác `version` thì 412.
    pub(crate) async fn reload(
        &self,
        transaction: &TenantTx,
        id: Uuid,
        version: Timestamp,
    ) -> Result<Entry, Error> {
        let entry = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(id))?;
        if entry.updated_at != version {
            return Err(autoxide_kernel::version::changed());
        }
        Ok(entry)
    }

    /// Ghi các cột đổi từ `before` sang `after`, với điều kiện phiên bản vẫn là của `before`.
    pub(crate) async fn save_state(
        &self,
        transaction: &TenantTx,
        before: &Entry,
        after: &Entry,
    ) -> Result<Entry, Error> {
        let update = changed_columns(transaction, before, after)
            .filter(Entry::UPDATED_AT.eq(before.updated_at));
        match update.returning().await {
            Ok(saved) => saved.into_iter().next().ok_or_else(autoxide_kernel::version::changed),
            Err(error) if autoxide_kernel::db::is_unique_violation(&error) => Err(Error::conflict(
                "content.slug_taken",
                "The slug `{slug}` is already used by another entry in the same language and place.",
            )
            .with_param("slug", &after.slug)),
            Err(error) => Err(error),
        }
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

/// Dữ liệu cho website làm mới cache: mục, đường dẫn mới, mọi đường dẫn cũ bị ảnh hưởng.
pub(crate) fn published_payload(
    entry: &Entry,
    path: Option<&str>,
    moved: &[Moved],
) -> PublishedChange {
    let stale = moved.iter().map(|(_, old, _)| old.clone()).collect();
    let changed = moved
        .iter()
        .filter(|(id, _, new)| *id != entry.id && !new.is_empty())
        .map(|(id, old, new)| MovedSubpage {
            entry_id: *id,
            old_path: old.clone(),
            path: new.clone(),
        })
        .collect();
    PublishedChange {
        entry_id: entry.id,
        kind: entry.kind.clone(),
        locale: entry.locale.clone(),
        translation_group_id: entry.translation_group_id,
        path: path.map(str::to_owned),
        stale_paths: stale,
        moved_subpages: changed,
    }
}

/// `expected` (`If-Match`) khác phiên bản của `entry`: 412.
pub(crate) fn check_version(entry: &Entry, expected: Option<Timestamp>) -> Result<(), Error> {
    if expected.is_some_and(|expected| expected != entry.updated_at) {
        return Err(autoxide_kernel::version::changed());
    }
    Ok(())
}

fn parent_not_published() -> Error {
    Error::conflict(
        "content.parent_not_published",
        "The parent page is not published yet. Publish it first.",
    )
}

pub(crate) fn path_taken(path: &str) -> Error {
    Error::conflict(
        "content.path_taken",
        "The address `{path}` is already used by another published entry in this language.",
    )
    .with_param("path", path)
}

/// Vi phạm unique (ngôn ngữ, đường dẫn) khi ghi bản công khai → `content.path_taken`.
fn unique_path(error: Error, path: &str) -> Error {
    if autoxide_kernel::db::is_unique_violation(&error) { path_taken(path) } else { error }
}
