//! Nhiều nút một lần: mỗi người giữ permission ở những nút nào trong các nút được hỏi (`PermissionHolders::reach`).
//!
//! Trang người lấy từ `holders::listed` (người giữ quyền ở ít nhất một nút). Ở đây đọc thêm, cho đúng người của trang:
//! membership có hiệu lực mang role cấp permission, độ sâu các role đó cấp, role nào toàn quyền, và (khi tính cả nhánh
//! dưới) chuỗi nút cha của nút các membership. Số câu cố định, không theo số nút hay số người. Rồi [`units_of`] tính trong
//! bộ nhớ, CÙNG luật với `holders::reaches`; test `holders_tests/reach_tests.rs` đối chiếu với `holders` hỏi từng nút.

use std::collections::{HashMap, HashSet};

use super::holders::{Asked, Chains, full_access, granting, in_force, listed};
use super::*;
use autoxide_kernel::access::Permission;
use autoxide_kernel::unstable::access::{Reach, ReachQuery};

/// Một grant của một người: nút của membership và độ sâu.
struct Held {
    at: OrgId,
    scope: String,
}

/// Quyền đang có hiệu lực của một người trên permission được hỏi.
#[derive(Default)]
struct Standing {
    /// Đang có role toàn quyền: chỉ có grant ở gốc, độ sâu cả khách (mọi grant khác không tính).
    full: bool,
    held: Vec<Held>,
}

/// Một trang người giữ `permission` ở ít nhất một nút của `query`, kèm các nút với tới. `allowed`, `all_staff`: như
/// `holders`.
pub(crate) async fn reach(
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    allowed: Option<&BTreeSet<String>>,
    permission: Permission,
    query: &ReachQuery,
    page: &PageRequest,
    all_staff: bool,
) -> Result<Page<Reach>, Error> {
    let asked = Asked {
        permission,
        units: &query.units,
        inherited: query.inherited,
        below: query.below,
        service_accounts: false,
    };
    let (found, facts) = listed(tenant, catalog, allowed, &asked, page, all_staff).await?;
    let Some(facts) = facts.filter(|_| !found.data.is_empty()) else {
        return Ok(found.map(|person| Reach::new(person.user_id, Vec::new())));
    };
    let read = tenant.db().read_latest();
    let root = root_of(tenant.id());
    let name = permission.name();
    let people = found.data.iter().map(|person| person.user_id);
    let memberships = read
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.is_in(people))
        .filter(in_force(&read, all_staff, &facts.activated))
        .filter(
            Cond::any()
                .with(UserRoleRow::ROLE_ID.in_sub(granting(&read, name)))
                .with(UserRoleRow::ROLE_ID.in_sub(full_access(&read))),
        )
        .all()
        .await?;
    let roles: BTreeSet<Uuid> = memberships.iter().map(|row| row.role_id).collect();
    let full: HashSet<Uuid> = read
        .find::<RoleRow>()
        .filter(RoleRow::ID.is_in(roles.iter().copied()))
        .filter(RoleRow::ID.in_sub(full_access(&read)))
        .all()
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    let mut scopes: HashMap<Uuid, Vec<String>> = HashMap::new();
    for row in read
        .find::<RolePermissionRow>()
        .filter(RolePermissionRow::PERMISSION.eq(name.to_owned()))
        .filter(RolePermissionRow::EFFECT.ne(DENY.to_owned()))
        .filter(RolePermissionRow::ROLE_ID.is_in(roles))
        .all()
        .await?
    {
        scopes.entry(row.role_id).or_default().push(row.scope);
    }
    let mut standings: HashMap<Uuid, Standing> = HashMap::new();
    let mut places = HashSet::new();
    for row in memberships {
        let standing = standings.entry(row.user_id).or_default();
        if full.contains(&row.role_id) {
            standing.full = true;
            continue;
        }
        let at = row.org_id.map_or(root, OrgId::from_uuid);
        places.insert(at);
        for scope in scopes.get(&row.role_id).into_iter().flatten() {
            standing.held.push(Held { at, scope: scope.clone() });
        }
    }
    // Cả nhánh dưới: membership ở nút X tính cho mọi nút được hỏi nằm trên X.
    let above = if query.below {
        Some(Chains::read(&read, tenant.id(), &places.into_iter().collect::<Vec<_>>()).await?)
    } else {
        None
    };
    Ok(found.map(|person| {
        let units = standings.get(&person.user_id).map_or_else(Vec::new, |standing| {
            units_of(standing, query, root, facts.scoped, &facts.chains, above.as_ref())
        });
        Reach::new(person.user_id, units)
    }))
}

/// Các nút của `query` mà `standing` với tới. Cùng luật với `holders::reaches`, từng nhánh theo thứ tự ở đó.
fn units_of(
    standing: &Standing,
    query: &ReachQuery,
    root: OrgId,
    scoped: bool,
    chains: &Chains,
    above: Option<&Chains>,
) -> Vec<OrgId> {
    let reaches = |unit: OrgId| {
        if standing.full {
            return query.inherited || unit == root;
        }
        standing.held.iter().any(|held| {
            let scope = Scope::parse(&held.scope).unwrap_or(Scope::Tenant);
            let from_above = query.inherited
                && match scope {
                    _ if !scoped => true,
                    Scope::Tenant => true,
                    Scope::Subtree => chains.covers(held.at, unit),
                    _ => false,
                };
            let from_below = above.is_some_and(|above| above.covers(unit, held.at));
            held.at == unit || from_above || from_below
        })
    };
    query.units.iter().copied().filter(|unit| reaches(*unit)).collect()
}
