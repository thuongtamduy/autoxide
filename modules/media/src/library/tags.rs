//! Nhãn (tag) của item, song song với thư mục: một item nằm trong đúng một thư mục
//! nhưng mang được nhiều nhãn.
//!
//! - Nhãn được tạo khi lần đầu gắn cho một item; tên không trùng (không phân biệt hoa
//!   thường), 1 tới 50 ký tự, không có `,` (dấu phẩy ngăn các nhãn khi tải lên).
//! - Gắn nhãn là thay cả bộ nhãn của item, trong cùng transaction với lệnh sửa item.
//! - Đúng khi chạy đồng thời trên cả hai database: tạo nhãn bằng `INSERT … ON CONFLICT DO
//!   NOTHING` rồi đọc lại; trước khi gắn thì "chạm" dòng nhãn (khoá tới hết transaction),
//!   lệnh xoá nhãn xoá dòng trước rồi mới gỡ khỏi item — không còn liên kết tới nhãn đã xoá.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    AcceptedBy, Cond, Queries, Tenant, TenantKey, TenantTx, count, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{item, item_tag, tag};
use crate::events::{self, TagSnapshot};
use crate::permissions::{MEDIA_READ, MEDIA_WRITE};
use crate::service::{MediaService, now};

/// Một nhãn.
pub(crate) type Tag = tag::Model;

/// Số nhãn tối đa của một item.
pub(crate) const MAX_TAGS_PER_ITEM: usize = 20;
/// Độ dài tối đa của tên nhãn, theo ký tự.
pub(crate) const TAG_MAX_LENGTH: usize = 50;

// Sắp danh sách nhãn theo gì.
/// Field to sort the tag list by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TagSort {
    /// Name, ignoring case (the default).
    #[default]
    Name,
    /// Creation time.
    CreatedAt,
}

impl TagSort {
    // Thứ tự khi client không gửi `order`: tên A→Z, thời gian mới nhất trước.
    pub(crate) fn default_order(self) -> autoxide_kernel::pagination::Order {
        use autoxide_kernel::pagination::Order;
        match self {
            TagSort::Name => Order::Asc,
            TagSort::CreatedAt => Order::Desc,
        }
    }
}

/// Một nhãn kèm số item (ngoài thùng rác) mang nó.
#[derive(Debug, Clone)]
pub(crate) struct TagWithCount {
    pub tag: Tag,
    pub items: u64,
}

/// Kiểm một bộ tên nhãn (thêm lỗi vào `problems` dưới tên trường `field`); trả các tên đã
/// bỏ khoảng trắng hai đầu, bỏ trùng (không phân biệt hoa thường), giữ thứ tự.
pub(crate) fn check_tags(
    names: &[String],
    field: &str,
    problems: &mut Vec<FieldError>,
) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut invalid = false;
    for name in names {
        let name = name.trim();
        let length = name.chars().count();
        if !(1..=TAG_MAX_LENGTH).contains(&length)
            || name.chars().any(|c| c == ',' || c.is_control())
        {
            invalid = true;
            continue;
        }
        let key = autoxide_kernel::unstable::search::normalize(name);
        if !kept
            .iter()
            .any(|existing| autoxide_kernel::unstable::search::normalize(existing) == key)
        {
            kept.push(name.to_owned());
        }
    }
    if invalid {
        problems.push(FieldError::new(
            field,
            "invalid",
            "each tag must be 1 to {tag_max_length} characters, without `,` or control characters",
        ).with_param("tag_max_length", TAG_MAX_LENGTH));
    }
    if kept.len() > MAX_TAGS_PER_ITEM {
        problems.push(
            FieldError::new(field, "length", "at most {max_tags_per_item} tags per item")
                .with_param("max_tags_per_item", MAX_TAGS_PER_ITEM),
        );
    }
    kept
}

/// Đặt bộ nhãn của item `item_id` thành `names` (đã qua [`check_tags`]), trong `transaction`.
/// Nhãn chưa có thì tạo. Trả tên các nhãn, như đã lưu, theo thứ tự tên.
pub(crate) async fn set_item_tags(
    transaction: &TenantTx,
    tenant: &TenantContext,
    item_id: Uuid,
    names: &[String],
) -> Result<Vec<String>, Error> {
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        ids.push(ensure_tag(transaction, tenant, name).await?);
    }
    let mut stale =
        transaction.delete::<item_tag::Model>().filter(item_tag::Model::ITEM_ID.eq(item_id));
    if !ids.is_empty() {
        stale = stale.filter(!item_tag::Model::TAG_ID.is_in(ids.clone()));
    }
    stale.exec().await?;
    if !ids.is_empty() {
        let links = ids.iter().map(|tag_id| item_tag::Model {
            tenant_id: TenantKey::new(tenant.id()),
            item_id,
            tag_id: *tag_id,
        });
        transaction
            .insert_many(links)
            .on_conflict_do_nothing([
                item_tag::Model::TENANT_ID.key(),
                item_tag::Model::ITEM_ID.key(),
                item_tag::Model::TAG_ID.key(),
            ])
            .exec()
            .await?;
    }
    Ok(tags_of(transaction, &[item_id]).await?.remove(&item_id).unwrap_or_default())
}

/// ID của nhãn `name`, tạo nếu chưa có; dòng nhãn bị khoá tới hết `transaction`.
async fn ensure_tag(
    transaction: &TenantTx,
    tenant: &TenantContext,
    name: &str,
) -> Result<Uuid, Error> {
    let key = autoxide_kernel::unstable::search::normalize(name);
    // Vài lần: lệnh xoá nhãn có thể chen vào giữa lúc tạo và lúc khoá.
    for _ in 0..3 {
        let now = now();
        let row = tag::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            name: name.to_owned(),
            name_key: key.clone(),
            search_key: autoxide_kernel::unstable::search::fold(name),
            created_at: now,
            updated_at: now,
        };
        transaction
            .insert(row)
            .on_conflict_do_nothing([tag::Model::TENANT_ID.key(), tag::Model::NAME_KEY.key()])
            .exec()
            .await?;
        let Some(found) =
            transaction.find::<Tag>().filter(tag::Model::NAME_KEY.eq(key.clone())).one().await?
        else {
            continue;
        };
        if transaction
            .find::<Tag>()
            .for_update()
            .filter(tag::Model::ID.eq(found.id))
            .one()
            .await?
            .is_some()
        {
            return Ok(found.id);
        }
    }
    Err(Error::internal(format!("the media tag `{name}` keeps disappearing while being assigned")))
}

/// Tên nhãn của từng item trong `ids` (theo thứ tự tên); item không nhãn thì không có mặt.
/// Hai câu query cho mọi item, không N+1.
pub(crate) async fn tags_of<H: Queries>(
    db: &H,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<String>>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let links = db
        .find::<item_tag::Model>()
        .filter(item_tag::Model::ITEM_ID.is_in(ids.to_vec()))
        .all()
        .await?;
    let tag_ids: Vec<Uuid> = links.iter().map(|link| link.tag_id).collect();
    let tags: HashMap<Uuid, Tag> = db
        .find::<Tag>()
        .filter(tag::Model::ID.is_in(tag_ids))
        .all()
        .await?
        .into_iter()
        .map(|tag| (tag.id, tag))
        .collect();
    let mut by_item: HashMap<Uuid, Vec<&Tag>> = HashMap::new();
    for link in &links {
        if let Some(tag) = tags.get(&link.tag_id) {
            by_item.entry(link.item_id).or_default().push(tag);
        }
    }
    Ok(by_item
        .into_iter()
        .map(|(item, mut tags)| {
            tags.sort_by(|a, b| a.name_key.cmp(&b.name_key));
            (item, tags.into_iter().map(|tag| tag.name.clone()).collect())
        })
        .collect())
}

/// ID của nhãn tên `name` (không phân biệt hoa thường), nếu có.
pub(crate) async fn find_tag<H: Queries>(db: &H, name: &str) -> Result<Option<Uuid>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let key = autoxide_kernel::unstable::search::normalize(name);
    Ok(db.find::<Tag>().filter(tag::Model::NAME_KEY.eq(key)).one().await?.map(|tag| tag.id))
}

/// Điều kiện "item mang nhãn `tag_id`", cho bộ lọc của danh sách (subquery dựng từ cùng handle
/// `db` với câu chính, nên lọc theo cùng khách).
pub(crate) fn has_tag<H: Queries>(db: &H, tag_id: Uuid) -> Cond<item::Model>
where
    Tenant: AcceptedBy<H::Access>,
{
    item::Model::ID
        .in_sub(db.sub(item_tag::Model::ITEM_ID).filter(item_tag::Model::TAG_ID.eq(tag_id)))
}

impl MediaService {
    /// Một trang nhãn, kèm số item mang mỗi nhãn. Cần `media.read`.
    pub(crate) async fn list_tags(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        search: Option<&str>,
        sort: TagSort,
        page: &PageRequest,
    ) -> Result<Page<TagWithCount>, Error> {
        principal.may_attempt(&MEDIA_READ)?;
        let read = tenant.db().read();
        let mut select = read.find::<Tag>();
        if let Some(search) = search.filter(|search| !search.trim().is_empty()) {
            select = select.filter(
                tag::Model::SEARCH_KEY.contains(&autoxide_kernel::unstable::search::fold(search)),
            );
        }
        let page = match sort {
            TagSort::CreatedAt => select.page(tag::Model::ID, page).await?,
            TagSort::Name => {
                select
                    .page_by(
                        tag::Model::NAME_KEY,
                        |row: &Tag| row.name_key.clone(),
                        tag::Model::ID,
                        page,
                    )
                    .await?
            }
        };
        let counts = self
            .count_items(tenant, principal, &page.data.iter().map(|tag| tag.id).collect::<Vec<_>>())
            .await?;
        Ok(page.map(|tag| TagWithCount { items: counts.get(&tag.id).copied().unwrap_or(0), tag }))
    }

    /// Nhãn `id`, kèm số item. Cần `media.read`.
    pub(crate) async fn get_tag(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<TagWithCount, Error> {
        principal.may_attempt(&MEDIA_READ)?;
        let tag = tenant
            .db()
            .read()
            .find::<Tag>()
            .filter(tag::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| tag_not_found(id))?;
        let items =
            self.count_items(tenant, principal, &[id]).await?.get(&id).copied().unwrap_or(0);
        Ok(TagWithCount { tag, items })
    }

    /// Đổi tên nhãn `id` (mọi item mang nó thấy tên mới). Cần `media.write`.
    pub(crate) async fn rename_tag(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        name: &str,
        expected: Option<Timestamp>,
    ) -> Result<TagWithCount, Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let mut problems = Vec::new();
        let names = check_tags(&[name.to_owned()], "name", &mut problems);
        let Some(name) = names.into_iter().next().filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Tag>()
            .filter(tag::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| tag_not_found(id))?;
        let mut update = transaction
            .update::<Tag>()
            .set(tag::Model::NAME_KEY, autoxide_kernel::unstable::search::normalize(&name))
            .set(tag::Model::SEARCH_KEY, autoxide_kernel::unstable::search::fold(&name))
            .set(tag::Model::NAME, name.clone())
            .set(tag::Model::UPDATED_AT, now())
            .filter(tag::Model::ID.eq(id));
        if let Some(expected) = expected {
            update = update.filter(tag::Model::UPDATED_AT.eq(expected));
        }
        // Không dòng nào đổi: `updated_at` khác bản người gọi đã đọc (như `RecordNotUpdated` cũ).
        let after = match update.returning().await {
            Ok(rows) => rows.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?,
            Err(error) => return Err(name_conflict(error, &name)),
        };
        let change = Change::updated(
            TagSnapshot { name: before.name.clone(), items: None },
            TagSnapshot { name: after.name.clone(), items: None },
        );
        let actor = Actor::from(principal);
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                events::tag_subject(id),
                &events::TagUpdated(change),
            )
            .await?;
        transaction.commit().await?;
        let items =
            self.count_items(tenant, principal, &[id]).await?.get(&id).copied().unwrap_or(0);
        Ok(TagWithCount { tag: after, items })
    }

    /// Xoá nhãn `id` và gỡ nó khỏi mọi item. Cần `media.write`.
    pub(crate) async fn delete_tag(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let transaction = tenant.db().begin_write().await?;
        let tag = transaction
            .find::<Tag>()
            .filter(tag::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| tag_not_found(id))?;
        // Xoá dòng nhãn TRƯỚC (khoá nó), rồi mới gỡ khỏi item (xem đầu file).
        let deleted = transaction.delete::<Tag>().filter(tag::Model::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(tag_not_found(id));
        }
        let unlinked = transaction
            .delete::<item_tag::Model>()
            .filter(item_tag::Model::TAG_ID.eq(id))
            .exec()
            .await?;
        let change = Change::deleted(TagSnapshot { name: tag.name.clone(), items: Some(unlinked) });
        let actor = Actor::from(principal);
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                events::tag_subject(id),
                &events::TagDeleted(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Số item ngoài thùng rác mang từng nhãn trong `ids`.
    /// Chỉ đếm item `principal` được thấy (nút, hay chỉ item của mình).
    async fn count_items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, u64>, Error> {
        let scope = principal.scope(
            &crate::permissions::MEDIA_READ,
            item::Model::ORG_ID,
            Some(item::Model::UPLOADED_BY),
        );
        let Ok(scope) = scope else { return Ok(HashMap::new()) };
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let read = tenant.db().read();
        let live =
            read.sub(item::Model::ID).filter(scope).filter(item::Model::TRASHED_AT.is_null());
        // `COUNT(*)` như `COUNT(item_id)` cũ: `item_id` là một phần khoá chính, không bao giờ NULL.
        let rows: Vec<(Uuid, i64)> = read
            .find::<item_tag::Model>()
            .filter(item_tag::Model::TAG_ID.is_in(ids.to_vec()))
            .filter(item_tag::Model::ITEM_ID.in_sub(live))
            .select((item_tag::Model::TAG_ID, count()))
            .group_by(item_tag::Model::TAG_ID)
            .all()
            .await?;
        Ok(rows.into_iter().map(|(id, count)| (id, u64::try_from(count).unwrap_or(0))).collect())
    }
}

fn name_conflict(error: Error, name: &str) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "media.tag_name_taken",
            "A tag named `{name}` already exists (names ignore case). Choose another name.",
        )
        .with_param("name", name)
    } else {
        error
    }
}

pub(crate) fn tag_not_found(id: Uuid) -> Error {
    Error::not_found("media.tag_not_found", "Media tag `{id}` does not exist.").with_param("id", id)
}
