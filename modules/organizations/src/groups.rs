//! Nhóm nút ngoài cây cho báo cáo: tập nút tự do trong MỘT khách (vd "cửa hàng
//! miền Bắc"), không theo cây, một nút ở nhiều nhóm được.
//!
//! **Nhóm không cấp quyền.** Quản lý nhóm cần `organizations.groups.manage` (chỉ cấp ở độ sâu
//! `tenant`, vì nhóm vắt qua nhiều nhánh); đọc nhóm cần `organizations.units.read`, và số thành viên
//! / danh sách thành viên luôn là phần GIAO với phạm vi đọc của người gọi — nút ngoài phạm vi chỉ lộ
//! thành số đếm (`excluded_org_count`), không lộ ID hay tên.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    AcceptedBy, Col, Cond, Queries, Tenant, TenantKey, TenantTx, count, is_unique_violation,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::{TextSearch, fold, word_key};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;

use uuid::Uuid;

use crate::entity::{Group, GroupMember, Unit};
use crate::events::{self, GroupSnapshot, MembersDelta};
use crate::permissions::{GROUPS_MANAGE, UNITS_READ};
use crate::service::OrgService;
use autoxide_kernel::unstable::version;

/// Số nút tối đa của một nhóm.
pub(crate) const MAX_MEMBERS: usize = 1000;
/// Số nút tối đa của một lệnh thêm.
pub(crate) const MAX_ADD: usize = 200;
const NAME_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 1000;

pub(crate) type GroupRow = Group;

/// Một nhóm kèm số thành viên trong phạm vi người gọi.
#[derive(Debug, Clone)]
pub(crate) struct GroupView {
    pub row: GroupRow,
    pub member_count: u64,
    /// Thành viên ngoài phạm vi người gọi (chỉ lộ số đếm).
    pub excluded_org_count: u64,
}

/// Thay đổi một nhóm; `None` giữ nguyên. `description: Some(None)` bỏ mô tả.
#[derive(Debug, Clone, Default)]
pub(crate) struct GroupChanges {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
}

/// Kết quả thêm thành viên.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Added {
    /// Nút mới vào nhóm (nút đã có không tính).
    pub added: u64,
    pub member_count: u64,
}

pub(crate) fn group_not_found(id: Uuid) -> Error {
    Error::not_found("organizations.group_not_found", "There is no unit group `{id}`.")
        .with_param("id", id)
}

fn name_taken(name: &str) -> Error {
    Error::conflict(
        "organizations.group_name_taken",
        "The group name `{name}` is already used by another group.",
    )
    .with_param("name", name)
}

fn snapshot(row: &GroupRow) -> GroupSnapshot {
    GroupSnapshot { id: row.id, name: row.name.clone(), description: row.description.clone() }
}

fn subject(id: Uuid) -> Option<String> {
    Some(format!("organizations.group:{id}"))
}

/// Tên (1–200 ký tự) và mô tả (tối đa 1000) đã bỏ khoảng trắng hai đầu; báo mọi lỗi một lần.
fn check(name: Option<&str>, description: Option<Option<&str>>) -> Result<GroupChanges, Error> {
    let mut problems = Vec::new();
    let name = name.map(str::trim);
    if name.is_some_and(|name| !(1..=NAME_MAX).contains(&name.chars().count())) {
        problems.push(
            FieldError::new("name", "length", "must be 1 to {max} characters, not only spaces")
                .with_param("max", NAME_MAX),
        );
    } else if let Some(folded) = name.map(|name| fold(name).chars().count())
        && folded > NAME_MAX
    {
        // Dạng so trùng tên tách chữ ra (một âm tiết tiếng Hàn thành hai ba chữ) nên có thể dài hơn tên, quá cột
        // `name_folded`: PostgreSQL từ chối, SQLite nhận. Báo như nhau trên cả hai.
        problems.push(
            FieldError::new(
                "name",
                "length",
                "is too long: written letter by letter to compare names it has {length} characters, at most {max}",
            )
            .with_param("length", folded)
            .with_param("max", NAME_MAX),
        );
    }
    let description = description.map(|text| text.map(str::trim).filter(|text| !text.is_empty()));
    if let Some(Some(text)) = description
        && text.chars().count() > DESCRIPTION_MAX
    {
        problems.push(
            FieldError::new("description", "length", "must be at most {max} characters long")
                .with_param("max", DESCRIPTION_MAX),
        );
    }
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok(GroupChanges {
        name: name.map(str::to_owned),
        description: description.map(|text| text.map(str::to_owned)),
    })
}

// `H`: handle đọc hay transaction ghi của khách — handle tự lọc theo khách.
async fn find<H: Queries>(handle: &H, id: Uuid) -> Result<GroupRow, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    handle.find::<Group>().filter(Group::ID.eq(id)).one().await?.ok_or_else(|| group_not_found(id))
}

/// Nhóm `id`, dòng đã khoá tới hết transaction: hai lệnh cùng nhóm nối đuôi nhau, nên lệnh thêm nút không ghi vào nhóm
/// một lệnh khác vừa xoá (dòng thành viên mồ côi), và ngược lại.
async fn find_locked(transaction: &TenantTx, id: Uuid) -> Result<GroupRow, Error> {
    transaction
        .find::<Group>()
        .filter(Group::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| group_not_found(id))
}

/// Ghi dấu nhóm vừa đổi (`updated_at` = phiên bản, `ETag`): số thành viên cũng là nội dung của nhóm.
async fn touch(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    transaction
        .update::<Group>()
        .set(Group::UPDATED_AT, Timestamp::now())
        .filter(Group::ID.eq(id))
        .exec()
        .await?;
    Ok(())
}

fn unique_name(error: Error, name: &str) -> Error {
    if is_unique_violation(&error) { name_taken(name) } else { error }
}

/// `(trong phạm vi người gọi, tổng)` số thành viên của từng nhóm `ids` — hai câu `GROUP BY`. Người gọi không có
/// `organizations.units.read` (quản lý nhóm mà không xem nút): không nút nào trong phạm vi.
async fn member_counts<H: Queries>(
    handle: &H,
    principal: &Principal,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, (u64, u64)>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let scope =
        match principal.scope(&UNITS_READ, GroupMember::ORG_ID, None::<Col<GroupMember, Uuid>>) {
            Err(error) if error.code() == "permission_denied" => Cond::any(),
            scope => scope?,
        };
    let count = async |scope: Option<Cond<GroupMember>>| -> Result<Vec<(Uuid, i64)>, Error> {
        let mut select =
            handle.find::<GroupMember>().filter(GroupMember::GROUP_ID.is_in(ids.to_vec()));
        if let Some(scope) = scope {
            select = select.filter(scope);
        }
        select.select((GroupMember::GROUP_ID, count())).group_by(GroupMember::GROUP_ID).all().await
    };
    let mut counts: BTreeMap<Uuid, (u64, u64)> = BTreeMap::new();
    for (id, total) in count(None).await? {
        counts.entry(id).or_default().1 = u64::try_from(total).unwrap_or(0);
    }
    for (id, visible) in count(Some(scope)).await? {
        counts.entry(id).or_default().0 = u64::try_from(visible).unwrap_or(0);
    }
    Ok(counts)
}

/// Nhóm `row` kèm số thành viên trong phạm vi người gọi.
async fn view<H: Queries>(
    handle: &H,
    principal: &Principal,
    row: GroupRow,
) -> Result<GroupView, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let counts = member_counts(handle, principal, &[row.id]).await?;
    let (member_count, total) = counts.get(&row.id).copied().unwrap_or_default();
    Ok(GroupView { row, member_count, excluded_org_count: total.saturating_sub(member_count) })
}

/// Tìm toàn văn trong danh sách nhóm: theo từ / đầu từ của tên, xếp theo mức khớp, trang keyset.
const GROUP_SEARCH: TextSearch<Group> = TextSearch::new(Group::SEARCH_TEXT, Group::ID);

impl OrgService {
    /// Một trang nhóm của khách (tìm theo tên không dấu); `member_count` chỉ đếm nút trong phạm vi
    /// `organizations.units.read` của người gọi.
    pub(crate) async fn list_groups(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        q: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<GroupView>, Error> {
        principal.may_attempt(&UNITS_READ)?;
        let read = tenant.db().read();
        let page = GROUP_SEARCH.page(read.find::<Group>(), q, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let counts = member_counts(&read, principal, &ids).await?;
        Ok(page.map(|row| {
            let (member_count, total) = counts.get(&row.id).copied().unwrap_or_default();
            GroupView { row, member_count, excluded_org_count: total.saturating_sub(member_count) }
        }))
    }

    /// Nhóm `id` kèm số thành viên trong phạm vi người gọi.
    pub(crate) async fn get_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<GroupView, Error> {
        principal.may_attempt(&UNITS_READ)?;
        let read = tenant.db().read();
        let row = find(&read, id).await?;
        view(&read, principal, row).await
    }

    pub(crate) async fn create_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        name: &str,
        description: Option<&str>,
    ) -> Result<GroupRow, Error> {
        principal.require(&GROUPS_MANAGE)?;
        let checked = check(Some(name), Some(description))?;
        let name = checked.name.unwrap_or_default();
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let row = Group {
            tenant_id: TenantKey::new(tenant.id()),
            id: Uuid::now_v7(),
            name_folded: fold(&name),
            search_text: word_key(&name),
            name: name.clone(),
            description: checked.description.flatten(),
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
        };
        transaction.insert(row.clone()).exec().await.map_err(|error| unique_name(error, &name))?;
        let change = Change::created(snapshot(&row));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                subject(row.id),
                &events::GroupCreated(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Đổi tên / mô tả. `expected`: `updated_at` người gọi đã đọc (`If-Match`). Trả nhóm sau khi đổi; người gọi không có
    /// `organizations.units.read` thì mọi thành viên là "ngoài phạm vi".
    pub(crate) async fn update_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: GroupChanges,
        expected: Option<Timestamp>,
    ) -> Result<GroupView, Error> {
        principal.require(&GROUPS_MANAGE)?;
        let checked = check(
            changes.name.as_deref(),
            changes.description.as_ref().map(|text| text.as_deref()),
        )?;
        let transaction = tenant.db().begin_write().await?;
        let before = find_locked(&transaction, id).await?;
        // Chỉ ghi cột lệnh này đổi (không ghi lại cả dòng đã đọc).
        let mut update = transaction
            .update::<Group>()
            .set(Group::UPDATED_AT, Timestamp::now())
            .filter(Group::ID.eq(id));
        if let Some(name) = &checked.name {
            update = update
                .set(Group::NAME_FOLDED, fold(name))
                .set(Group::SEARCH_TEXT, word_key(name))
                .set(Group::NAME, name.clone());
        }
        if let Some(description) = checked.description {
            update = update.set(Group::DESCRIPTION, description);
        }
        if let Some(expected) = expected {
            update = update.filter(Group::UPDATED_AT.eq(expected));
        }
        let name = checked.name.clone().unwrap_or_else(|| before.name.clone());
        let changed = update.returning().await.map_err(|error| unique_name(error, &name))?;
        let after = changed.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?;
        let change = Change::updated(snapshot(&before), snapshot(&after));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                subject(id),
                &events::GroupUpdated(change),
            )
            .await?;
        // Đếm thành viên ngay trong transaction: đọc lại bằng `read()` sau khi ghi có thể gặp bản sao trễ.
        let after = view(&transaction, principal, after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá nhóm cùng danh sách thành viên; số liệu báo cáo không bị xoá. `expected`: như `update_group`.
    pub(crate) async fn delete_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.require(&GROUPS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng nhóm TRƯỚC khi xoá thành viên: lệnh thêm nút đang chạy hoặc xong trước (dòng của nó bị xoá ở đây),
        // hoặc chờ rồi thấy nhóm không còn.
        let before = find_locked(&transaction, id).await?;
        version::require(before.updated_at, expected)?;
        transaction.delete::<GroupMember>().filter(GroupMember::GROUP_ID.eq(id)).exec().await?;
        transaction.delete::<Group>().filter(Group::ID.eq(id)).exec().await?;
        let change = Change::deleted(snapshot(&before));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                subject(id),
                &events::GroupDeleted(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Một trang thành viên trong phạm vi đọc của người gọi (số nút ngoài phạm vi: `get_group`).
    pub(crate) async fn list_members(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<GroupMember>, Error> {
        principal.may_attempt(&UNITS_READ)?;
        let read = tenant.db().read();
        find(&read, id).await?;
        let scope =
            principal.scope(&UNITS_READ, GroupMember::ORG_ID, None::<Col<GroupMember, Uuid>>)?;
        read.find::<GroupMember>()
            .filter(GroupMember::GROUP_ID.eq(id))
            .filter(scope)
            .page_keyed(GroupMember::ORG_ID, |row| row.org_id, page)
            .await
    }

    /// Thêm nút vào nhóm; nút đã có bỏ qua (gọi lại không trùng, kể cả hai lời gọi cùng lúc). Nút
    /// không thuộc khách → `organizations.group_member_invalid`; quá 1 000 nút →
    /// `organizations.group_too_large`.
    pub(crate) async fn add_members(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org_ids: &[Uuid],
    ) -> Result<Added, Error> {
        principal.require(&GROUPS_MANAGE)?;
        let wanted: BTreeSet<Uuid> = org_ids.iter().copied().collect();
        if wanted.is_empty() || wanted.len() > MAX_ADD {
            return Err(Error::validation(vec![
                FieldError::new("org_ids", "length", "must list 1 to {max} unit ids")
                    .with_param("max", MAX_ADD),
            ]));
        }
        let transaction = tenant.db().begin_write().await?;
        let before = find_locked(&transaction, id).await?;
        // Dòng nhóm đã khoá: hai lệnh thêm cùng nhóm nối đuôi nhau (khoá dòng trên Postgres, single-writer trên SQLite),
        // nên trần 1 000 nút đếm đúng.
        let found: BTreeSet<Uuid> = transaction
            .find::<Unit>()
            .filter(Unit::ID.is_in(wanted.iter().copied()))
            .select((Unit::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let missing: Vec<String> = wanted.difference(&found).map(ToString::to_string).collect();
        if !missing.is_empty() {
            return Err(Error::new(
                ErrorKind::Validation,
                "organizations.group_member_invalid",
                "These units do not belong to this tenant: {ids}.",
            )
            .with_param("ids", missing.join(", ")));
        }
        let now = Timestamp::now();
        let rows = wanted.iter().map(|org| GroupMember {
            tenant_id: TenantKey::new(tenant.id()),
            group_id: id,
            org_id: *org,
            added_by: Some(principal.user_id()),
            added_at: now,
        });
        let inserted = transaction
            .insert_many(rows)
            .on_conflict_do_nothing([
                GroupMember::TENANT_ID.key(),
                GroupMember::GROUP_ID.key(),
                GroupMember::ORG_ID.key(),
            ])
            .exec()
            .await?;
        let member_count =
            transaction.find::<GroupMember>().filter(GroupMember::GROUP_ID.eq(id)).count().await?;
        let member_count = u64::try_from(member_count).unwrap_or(0);
        if member_count > MAX_MEMBERS as u64 {
            return Err(too_large());
        }
        if inserted > 0 {
            touch(&transaction, id).await?;
            let change = events::GroupMembersChanged {
                before: snapshot(&before),
                after: MembersDelta { id, added: inserted, removed: 0 },
            };
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject(id), &change)
                .await?;
        }
        transaction.commit().await?;
        Ok(Added { added: inserted, member_count })
    }

    /// Bỏ nút `org_id` khỏi nhóm; nút không có trong nhóm thì không làm gì.
    pub(crate) async fn remove_member(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org_id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&GROUPS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let before = find_locked(&transaction, id).await?;
        let removed = transaction
            .delete::<GroupMember>()
            .filter(GroupMember::GROUP_ID.eq(id))
            .filter(GroupMember::ORG_ID.eq(org_id))
            .exec()
            .await?;
        if removed > 0 {
            touch(&transaction, id).await?;
            let change = events::GroupMembersChanged {
                before: snapshot(&before),
                after: MembersDelta { id, added: 0, removed },
            };
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject(id), &change)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

fn too_large() -> Error {
    Error::new(
        ErrorKind::Validation,
        "organizations.group_too_large",
        "A group can have at most {max} units.",
    )
    .with_param("max", MAX_MEMBERS)
}

#[autoxide_kernel::async_trait]
impl crate::api::OrgGroups for OrgService {
    async fn members(
        &self,
        tenant: &TenantContext,
        group: Uuid,
    ) -> Result<Option<Vec<OrgId>>, Error> {
        let read = tenant.db().read();
        let exists = read.find::<Group>().filter(Group::ID.eq(group)).exists().await?;
        if !exists {
            return Ok(None);
        }
        let ids: Vec<(Uuid,)> = read
            .find::<GroupMember>()
            .filter(GroupMember::GROUP_ID.eq(group))
            .select((GroupMember::ORG_ID,))
            .all()
            .await?;
        Ok(Some(ids.into_iter().map(|(id,)| OrgId::from_uuid(id)).collect()))
    }
}
