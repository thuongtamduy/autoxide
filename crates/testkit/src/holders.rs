//! In-memory permission holders and unit members for module tests: implements the kernel's `dyn PermissionHolders` without the `auth`
//! module (the real rule is exercised by `auth`'s own tests on both databases).

use std::sync::Mutex;

use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, Page, PageRequest, Pagination};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::unstable::access::{
    Holder, HolderKind, HolderQuery, MemberQuery, PermissionHolders, Reach, ReachQuery,
};
use autoxide_kernel::unstable::pagination::id_cursor;
use uuid::Uuid;

/// Holders a test sets up by hand: [`FakeHolders::hold`] says "this account holds this permission at this unit". It
/// does not model the organization tree: a query matches the entries at exactly its unit, whatever `inherited` /
/// `below` say — put an entry at every unit the test asks about. `service_accounts` is honoured, and pages are keyset
/// pages by user id like the real provider. It never fails: no 404 for an unknown unit, no `tenant_suspended`.
///
/// [`FakeHolders::join`] says "this account is a member of this unit"; a members query matches the members at
/// exactly its unit, whatever `below` says, like holders — [`FakeHolders::last_member_query`] shows what was asked.
/// A reach query matches the same entries, at each of its units.
///
/// ```
/// use autoxide_kernel::access::Permission;
/// use autoxide_kernel::tenancy::root_of;
/// use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
/// use autoxide_kernel::unstable::access::HolderKind;
/// use autoxide_testkit::FakeHolders;
///
/// const APPROVE: Permission = Permission::new("orders.approve", "Approve orders.");
/// let holders = FakeHolders::new();
/// holders.hold(DEFAULT_TENANT, &APPROVE, root_of(DEFAULT_TENANT), uuid::Uuid::now_v7(), HolderKind::Person);
/// ```
#[derive(Debug, Default)]
pub struct FakeHolders {
    entries: Mutex<Vec<Entry>>,
    members: Mutex<Vec<Member>>,
    last_member_query: Mutex<Option<MemberQuery>>,
}

#[derive(Debug, Clone, Copy)]
struct Member {
    tenant: TenantId,
    unit: OrgId,
    holder: Holder,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    tenant: TenantId,
    permission: &'static str,
    unit: OrgId,
    holder: Holder,
}

impl FakeHolders {
    /// No holder anywhere.
    pub fn new() -> Self {
        Self::default()
    }

    /// Account `user_id` of tenant `tenant` holds `permission` at `unit`. Adding the same entry twice keeps one.
    pub fn hold(
        &self,
        tenant: TenantId,
        permission: &autoxide_kernel::access::Permission,
        unit: OrgId,
        user_id: Uuid,
        kind: HolderKind,
    ) {
        let entry = Entry {
            tenant,
            permission: permission.name(),
            unit,
            holder: Holder::new(user_id, kind),
        };
        let mut entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let known = entries.iter().any(|known| {
            known.tenant == tenant
                && known.permission == entry.permission
                && known.unit == unit
                && known.holder.user_id == user_id
        });
        if !known {
            entries.push(entry);
        }
    }

    /// Account `user_id` of tenant `tenant` is a member of `unit`. Adding the same member twice keeps one.
    pub fn join(&self, tenant: TenantId, unit: OrgId, user_id: Uuid, kind: HolderKind) {
        let mut members = self.members.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let known = members.iter().any(|known| {
            known.tenant == tenant && known.unit == unit && known.holder.user_id == user_id
        });
        if !known {
            members.push(Member { tenant, unit, holder: Holder::new(user_id, kind) });
        }
    }

    /// The last query [`PermissionHolders::members`] was called with, if any.
    pub fn last_member_query(&self) -> Option<MemberQuery> {
        *self.last_member_query.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Account `user_id` of tenant `tenant` no longer holds anything nor is a member anywhere (locked, deleted).
    pub fn forget(&self, tenant: TenantId, user_id: Uuid) {
        let mut entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.retain(|entry| entry.tenant != tenant || entry.holder.user_id != user_id);
        let mut members = self.members.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        members.retain(|member| member.tenant != tenant || member.holder.user_id != user_id);
    }
}

/// One keyset page by user id of `found`, as the real provider pages.
fn page_of(mut found: Vec<Holder>, page: &PageRequest) -> Page<Holder> {
    found.sort_by_key(|holder| holder.user_id);
    if page.order() == Order::Desc {
        found.reverse();
    }
    let total = page.wants_total().then(|| u64::try_from(found.len()).unwrap_or(u64::MAX));
    if let Some(cursor) = page.cursor() {
        found.retain(|holder| match page.order() {
            Order::Asc => holder.user_id > cursor,
            Order::Desc => holder.user_id < cursor,
        });
    }
    let limit = page.limit() as usize;
    let more = found.len() > limit;
    found.truncate(limit);
    let next =
        if more { found.last().map(|last| id_cursor(last.user_id, page.order())) } else { None };
    Page { data: found, pagination: Pagination::new(page.limit(), next).with_total(total) }
}

#[autoxide_kernel::async_trait]
impl PermissionHolders for FakeHolders {
    async fn holders(
        &self,
        tenant: &TenantContext,
        query: &HolderQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        let found: Vec<Holder> = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|entry| {
                entry.tenant == tenant.id()
                    && entry.permission == query.permission.name()
                    && entry.unit == query.unit
                    && (query.service_accounts || entry.holder.kind != HolderKind::Service)
            })
            .map(|entry| entry.holder)
            .collect();
        Ok(page_of(found, page))
    }

    async fn members(
        &self,
        tenant: &TenantContext,
        query: &MemberQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        *self.last_member_query.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(*query);
        let found: Vec<Holder> = self
            .members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|member| {
                member.tenant == tenant.id()
                    && member.unit == query.unit
                    && (query.service_accounts || member.holder.kind != HolderKind::Service)
            })
            .map(|member| member.holder)
            .collect();
        Ok(page_of(found, page))
    }

    async fn reach(
        &self,
        tenant: &TenantContext,
        query: &ReachQuery,
        page: &PageRequest,
    ) -> Result<Page<Reach>, Error> {
        // (nút, người) khớp, theo người giữ quyền hay theo thành viên.
        let matching: Vec<(OrgId, Holder)> = match &query.permission {
            Some(permission) => self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|entry| {
                    entry.tenant == tenant.id() && entry.permission == permission.name()
                })
                .map(|entry| (entry.unit, entry.holder))
                .collect(),
            None => self
                .members
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|member| member.tenant == tenant.id())
                .map(|member| (member.unit, member.holder))
                .collect(),
        };
        let mut people: Vec<Holder> = Vec::new();
        for (unit, holder) in &matching {
            if holder.kind == HolderKind::Person
                && query.units.contains(unit)
                && !people.contains(holder)
            {
                people.push(*holder);
            }
        }
        Ok(page_of(people, page).map(|person| {
            let reached = query.units.iter().copied().filter(|unit| {
                matching.iter().any(|(at, holder)| at == unit && holder.user_id == person.user_id)
            });
            Reach::new(person.user_id, reached.collect())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::access::Permission;
    use autoxide_kernel::tenancy::root_of;
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

    const APPROVE: Permission = Permission::new("orders.approve", "Approve orders.");

    #[tokio::test]
    async fn tra_theo_nut_loai_bo_tai_khoan_dich_vu_va_phan_trang() {
        crate::TestDatabase::run(async |test| {
            let holders = FakeHolders::new();
            let root = root_of(DEFAULT_TENANT);
            let (first, second, robot) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
            holders.hold(DEFAULT_TENANT, &APPROVE, root, second, HolderKind::Person);
            holders.hold(DEFAULT_TENANT, &APPROVE, root, first, HolderKind::Person);
            holders.hold(DEFAULT_TENANT, &APPROVE, root, robot, HolderKind::Service);
            holders.hold(
                DEFAULT_TENANT,
                &APPROVE,
                OrgId::from_uuid(Uuid::now_v7()),
                Uuid::now_v7(),
                HolderKind::Person,
            );
            let database = test.connect().await.unwrap();
            let tenant = TenantContext::default_on(database);
            let query = HolderQuery::new(APPROVE, root);
            let page =
                holders.holders(&tenant, &query, &PageRequest::first(1, Order::Asc)).await.unwrap();
            assert_eq!(page.data, vec![Holder::new(first, HolderKind::Person)]);
            let cursor = page.pagination.next_cursor.expect("còn trang sau");
            assert!(!cursor.is_empty());
            let rest = holders
                .holders(&tenant, &query, &PageRequest::first(10, Order::Asc).after(first))
                .await
                .unwrap();
            assert_eq!(rest.data, vec![Holder::new(second, HolderKind::Person)]);
            assert!(rest.pagination.next_cursor.is_none());
            let all = holders
                .holders(
                    &tenant,
                    &query.with_service_accounts(),
                    &PageRequest::first(10, Order::Asc),
                )
                .await
                .unwrap();
            assert_eq!(all.data.len(), 3);
            holders.forget(DEFAULT_TENANT, first);
            let left = holders
                .holders(&tenant, &query, &PageRequest::first(10, Order::Asc))
                .await
                .unwrap();
            assert_eq!(left.data, vec![Holder::new(second, HolderKind::Person)]);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn thanh_vien_theo_nut_va_tai_khoan_dich_vu() {
        crate::TestDatabase::run(async |test| {
            let holders = FakeHolders::new();
            let root = root_of(DEFAULT_TENANT);
            let other = OrgId::from_uuid(Uuid::now_v7());
            let (person, robot, elsewhere) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
            holders.join(DEFAULT_TENANT, root, person, HolderKind::Person);
            holders.join(DEFAULT_TENANT, root, person, HolderKind::Person);
            holders.join(DEFAULT_TENANT, root, robot, HolderKind::Service);
            holders.join(DEFAULT_TENANT, other, elsewhere, HolderKind::Person);
            let database = test.connect().await.unwrap();
            let tenant = TenantContext::default_on(database);
            let first = PageRequest::first(10, Order::Asc).counted();
            let page = holders.members(&tenant, &MemberQuery::new(root), &first).await.unwrap();
            assert_eq!(page.data, vec![Holder::new(person, HolderKind::Person)]);
            assert_eq!(page.pagination.total, Some(1));
            let all = holders
                .members(&tenant, &MemberQuery::new(root).with_service_accounts(), &first)
                .await
                .unwrap();
            assert_eq!(all.data.len(), 2);
            assert_eq!(
                holders.last_member_query(),
                Some(MemberQuery::new(root).with_service_accounts())
            );
            // Nhiều nút: mỗi người một dòng, kèm đúng các nút người đó ở.
            holders.join(DEFAULT_TENANT, other, person, HolderKind::Person);
            let reach =
                holders.reach(&tenant, &ReachQuery::members([other, root]), &first).await.unwrap();
            assert_eq!(
                reach.data,
                vec![Reach::new(person, vec![other, root]), Reach::new(elsewhere, vec![other])]
            );
            assert_eq!(reach.pagination.total, Some(2));
            holders.forget(DEFAULT_TENANT, person);
            let left = holders.members(&tenant, &MemberQuery::new(root), &first).await.unwrap();
            assert!(left.data.is_empty());
        })
        .await
        .unwrap();
    }
}
