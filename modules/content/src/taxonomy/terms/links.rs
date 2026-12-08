//! Liên kết term của mục: đọc bộ term của mục, thay bộ term (có hiệu lực ngay, cả với bản công khai), event "mục
//! đổi" dùng chung với liên kết tác giả.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::Term;
use crate::entity::entry_term::EntryTermRow;
use crate::events::{self, AuthorLinks, EntryLinksChange, TermLinks};
use crate::service::{ContentService, invalid};

/// Số term tối đa của một mục.
const MAX_PER_ENTRY: usize = 50;

/// ID term của từng mục trong `ids`, theo thứ tự gắn.
pub(crate) async fn term_ids_of(
    connection: &impl Handle<Access = InTenant>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, Error> {
    let mut found: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if ids.is_empty() {
        return Ok(found);
    }
    let links = connection
        .find::<EntryTermRow>()
        .filter(EntryTermRow::ENTRY_ID.is_in(ids.iter().copied()))
        .order_asc(EntryTermRow::SORT_ORDER)
        .all()
        .await?;
    for link in links {
        found.entry(link.entry_id).or_default().push(link.term_id);
    }
    Ok(found)
}

impl ContentService {
    /// ID term của từng mục trong `ids`, theo thứ tự gắn (để API trả mục kèm term).
    pub(crate) async fn term_ids(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<Uuid>>, Error> {
        term_ids_of(&tenant.db().read(), ids).await
    }
}

impl ContentService {
    /// Thay bộ term của mục `entry_id` (theo thứ tự; term đầu là chính). Có hiệu lực ngay, cả
    /// với bản công khai. Cần `content.write` (hay `content.write_own` trên mục của mình; không
    /// cần `content.read`, như mọi thao tác sửa mục), và quyền đăng khi mục đang công
    /// khai.
    pub(crate) async fn set_entry_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        term_ids: Vec<Uuid>,
    ) -> Result<Vec<Uuid>, Error> {
        crate::permissions::require_create(principal)?;
        let entry = self.load_checked(tenant, entry_id, None).await?;
        crate::permissions::require_org(principal, tenant, &entry, crate::permissions::Need::Write)
            .await?;
        crate::permissions::require_write(principal, &entry)?;
        let mut ids: Vec<Uuid> = Vec::new();
        for id in term_ids {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.len() > MAX_PER_ENTRY {
            return Err(invalid(vec![
                FieldError::new("term_ids", "length", "at most {max_per_entry} terms")
                    .with_param("max_per_entry", MAX_PER_ENTRY),
            ]));
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng mục trước khi xoá rồi chèn lại liên kết: hai lệnh gắn cùng lúc chạy lần lượt
        // (không vấp unique thành lỗi 500 trên Postgres), và lệnh xoá mục chạy cùng lúc không để
        // lại liên kết mồ côi. Trạng thái (cần quyền đăng không) kiểm lại trên bản đã khoá; luật ghi kiểm lại trong
        // transaction (khoá nút, bản mới nhất; kiểm trên kết nối đọc có thể trễ).
        let entry =
            crate::permissions::lock_for_links(principal, &transaction, tenant, &entry).await?;
        let known = transaction.find::<Term>().filter(Term::ID.is_in(ids.clone())).count().await?;
        if usize::try_from(known).ok() != Some(ids.len()) {
            return Err(invalid(vec![FieldError::new(
                "term_ids",
                "not_found",
                "every id must be an existing category or tag",
            )]));
        }
        let before =
            term_ids_of(&transaction, &[entry_id]).await?.remove(&entry_id).unwrap_or_default();
        transaction
            .delete::<EntryTermRow>()
            .filter(EntryTermRow::ENTRY_ID.eq(entry_id))
            .exec()
            .await?;
        let links = ids.iter().enumerate().map(|(order, term_id)| EntryTermRow {
            tenant_id: tenant.id().into(),
            entry_id,
            term_id: *term_id,
            sort_order: i32::try_from(order).unwrap_or(i32::MAX),
        });
        transaction.insert_many(links).exec().await?;
        self.record_link_change(
            tenant,
            &transaction,
            principal,
            &entry,
            LinkChange { field: LinkField::Terms, before, after: ids.clone() },
        )
        .await?;
        transaction.commit().await?;
        Ok(ids)
    }

    /// Event "mục đổi" khi term / tác giả đổi; mục đang công khai thì kèm dữ liệu làm mới cache.
    pub(crate) async fn record_link_change(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        principal: &Principal,
        entry: &crate::entries::Entry,
        link: LinkChange,
    ) -> Result<(), Error> {
        let LinkChange { field, before, after } = link;
        let path =
            crate::publishing::paths::paths(transaction, &[entry.id]).await?.remove(&entry.id);
        let published = path
            .as_deref()
            .map(|path| crate::publishing::published_payload(entry, Some(path), &[]));
        let org_id = entry.org_id;
        let event = match field {
            LinkField::Terms => events::EntryUpdated::Terms(Box::new(EntryLinksChange {
                before: TermLinks { org_id, term_ids: before },
                after: TermLinks { org_id, term_ids: after },
                published,
            })),
            LinkField::Authors => events::EntryUpdated::Authors(Box::new(EntryLinksChange {
                before: AuthorLinks { org_id, author_ids: before },
                after: AuthorLinks { org_id, author_ids: after },
                published,
            })),
        };
        self.outbox
            .record(
                transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(entry.id),
                &event,
            )
            .await?;
        Ok(())
    }
}

/// Danh sách liên kết của một mục đổi (term hay tác giả): loại liên kết, trước, sau.
pub(crate) struct LinkChange {
    pub field: LinkField,
    pub before: Vec<Uuid>,
    pub after: Vec<Uuid>,
}

/// Loại liên kết của mục: quyết định khoá trong payload (`term_ids` hay `author_ids`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum LinkField {
    Terms,
    Authors,
}
