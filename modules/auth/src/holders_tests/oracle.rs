//! Đối chiếu `PermissionHolders` với `require_at` thật trên cây, role, membership, kích hoạt, MFA sinh ngẫu nhiên.
//! Cả SQLite và Postgres.

use std::collections::BTreeSet;

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::HolderQuery;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::*;
use crate::role::activation::ACTIVE;
use crate::user::entity::UserRow;

/// Hạt của lượt ở khách chưa dựng cây tổ chức.
const BARE: u64 = 31_337;

/// Bộ sinh số giả ngẫu nhiên có hạt cố định (xorshift): test lặp lại được, không cần thư viện.
struct Seeded(u64);

impl Seeded {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.next(100) < percent
    }
}

/// Đối chiếu: với cây, role, membership, kích hoạt, MFA sinh ngẫu nhiên, mỗi (người, nút, permission) được liệt kê khi
/// và chỉ khi `require_at` thật qua — và hai tuỳ chọn khớp với định nghĩa của chúng trên grant thật.
#[tokio::test]
async fn khop_voi_require_that() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let (mut some, mut partial) = (0, 0);
        for seed in [7_u64, 1_234_567, 99_991, BARE] {
            let mut random = Seeded(seed);
            // Cây mới cho mỗi hạt ở một khách mới, để các lượt không lẫn nhau.
            let tenant = if seed == 7 { tenant.clone() } else { other_tenant(&services) };
            // Hạt `BARE`: khách chưa dựng cây — chỉ có gốc, closure không có dòng nào; membership ở gốc ghi NULL hay ghi
            // rõ id gốc.
            let units = if seed == BARE {
                vec![root_of(tenant.id())]
            } else {
                let parents: Vec<usize> = (1..7).map(|index| random.next(index)).collect();
                tree(&services, tenant.id(), &parents).await
            };
            let scopes = ["own", "unit", "subtree", "tenant", "deny", "odd"];
            // Role toàn quyền chỉ có dòng cấm: luôn có trong mỗi lượt (sinh ngẫu nhiên hiếm khi ra).
            let deny_only = RoleSpec { rules: &[("notes.read", "deny")], mfa: false, all: true };
            let mut roles = vec![make_role(&tenant, deny_only).await];
            for _ in 0..6 {
                let mut rules = Vec::new();
                for permission in ["notes.read", "notes.write", "auth.users.read"] {
                    if random.chance(60) {
                        rules.push((permission, scopes[random.next(scopes.len())]));
                    }
                }
                let spec =
                    RoleSpec { rules: &rules, mfa: random.chance(25), all: random.chance(10) };
                roles.push(make_role(&tenant, spec).await);
            }
            let now = Timestamp::now();
            let hour = Duration::from_hours(1);
            let mut users = Vec::new();
            for _ in 0..12 {
                let realm = if random.chance(10) { "end_user" } else { "staff" };
                let kind = if random.chance(15) { "service" } else { "person" };
                let user = make_user(&tenant, realm, kind, random.chance(10)).await;
                match random.next(4) {
                    0 => second_factor(&tenant, user, "totp").await,
                    1 => second_factor(&tenant, user, "unconfirmed").await,
                    2 => second_factor(&tenant, user, "passkey").await,
                    _ => {}
                }
                let mut held = BTreeSet::new();
                for _ in 0..random.next(4) {
                    let role = roles[random.next(roles.len())];
                    let index = random.next(units.len());
                    // Cột NULL là nút gốc: thỉnh thoảng ghi NULL thay cho id gốc.
                    let unit =
                        if index == 0 && random.chance(50) { None } else { Some(units[index]) };
                    let place = unit.unwrap_or(units[0]);
                    if !held.insert((role, place.as_uuid())) {
                        continue;
                    }
                    let eligible = random.chance(30);
                    let conditions =
                        random.chance(15).then_some(r#"{"allowed_ips":["203.0.113.0/24"]}"#);
                    member(&tenant, user, role, unit, eligible, conditions).await;
                    if eligible {
                        match random.next(3) {
                            0 => {
                                activation(
                                    &tenant,
                                    (user, role, place),
                                    ACTIVE,
                                    now - hour,
                                    now + hour,
                                )
                                .await
                            }
                            1 => {
                                activation(
                                    &tenant,
                                    (user, role, place),
                                    ACTIVE,
                                    now - hour - hour,
                                    now - hour,
                                )
                                .await
                            }
                            _ => {}
                        }
                    }
                }
                // Lần kích hoạt mồ côi (membership không có).
                if random.chance(10) {
                    let place = units[random.next(units.len())];
                    let role = roles[random.next(roles.len())];
                    if !held.contains(&(role, place.as_uuid())) {
                        activation(&tenant, (user, role, place), ACTIVE, now - hour, now + hour)
                            .await;
                    }
                }
                users.push(user);
            }
            let allowed: Option<BTreeSet<String>> = random
                .chance(50)
                .then(|| ["notes.read".to_owned(), "notes.write".to_owned()].into());
            let read = tenant.db().read_latest();
            let mut principals = Vec::new();
            for user in &users {
                principals.push((
                    *user,
                    real_principal(&services, &tenant, *user, allowed.as_ref()).await,
                ));
            }
            let kinds: Vec<(Uuid, bool)> = {
                let rows = read.find::<UserRow>().all().await.unwrap();
                rows.into_iter().map(|row| (row.id, row.kind == "service")).collect()
            };
            for permission in
                [NOTES_READ, NOTES_WRITE, Permission::new("auth.users.read", "Read users.")]
            {
                for unit in &units {
                    let base = HolderQuery::new(permission, *unit).with_service_accounts();
                    for (inherited, below) in
                        [(true, false), (false, false), (true, true), (false, true)]
                    {
                        let mut query = base;
                        if !inherited {
                            query = query.not_inherited();
                        }
                        if below {
                            query = query.including_below();
                        }
                        let listed: BTreeSet<Uuid> =
                            all_holders(&services, &tenant, query, allowed.as_ref(), 3)
                                .await
                                .into_iter()
                                .map(|h| h.user_id)
                                .collect();
                        let mut expected = BTreeSet::new();
                        for (user, principal) in &principals {
                            let Some(principal) = principal else { continue };
                            if expect(
                                &read, &tenant, principal, permission, *unit, inherited, below,
                                &units,
                            )
                            .await
                            {
                                expected.insert(*user);
                            }
                        }
                        assert_eq!(
                            listed,
                            expected,
                            "hạt {seed}, {} ở {unit:?}, kế thừa {inherited}, cả nhánh dưới {below}",
                            permission.name()
                        );
                        // Không có tuỳ chọn: chỉ người, không tài khoản dịch vụ.
                        if inherited && !below {
                            let query = HolderQuery::new(permission, *unit);
                            let people: BTreeSet<Uuid> =
                                all_holders(&services, &tenant, query, allowed.as_ref(), 50)
                                    .await
                                    .into_iter()
                                    .map(|h| h.user_id)
                                    .collect();
                            let mut only_people = expected.clone();
                            only_people.retain(|user| {
                                kinds.iter().any(|(id, service)| id == user && !service)
                            });
                            assert_eq!(people, only_people);
                        }
                        // Đếm để chắc dữ liệu sinh ra không tầm thường (không phải ai cũng có / không ai có).
                        if !expected.is_empty() {
                            some += 1;
                        }
                        if expected.len() < principals.iter().filter(|(_, p)| p.is_some()).count() {
                            partial += 1;
                        }
                    }
                }
            }
        }
        assert!(some > 20 && partial > 20, "dữ liệu sinh ra quá tầm thường: {some} / {partial}");
    })
    .await
    .unwrap();
}

/// Người có `principal` có được liệt kê với truy vấn (`permission`, `unit`, `inherited`, `below`) không, theo định nghĩa
/// của `HolderQuery`, tính từ quyền thật.
#[allow(clippy::too_many_arguments)]
async fn expect<H: autoxide_kernel::db::Executor>(
    read: &H,
    tenant: &TenantContext,
    principal: &Principal,
    permission: Permission,
    unit: OrgId,
    inherited: bool,
    below: bool,
    units: &[OrgId],
) -> bool {
    let passes = async |target: OrgId| {
        if permission.is_scoped() {
            principal.require_at(read, &permission, OrgTarget::unowned(target)).await.is_ok()
        } else {
            principal.require(&permission).is_ok()
        }
    };
    // Nút của membership góp grant (role toàn quyền: gốc).
    let held_at = |target: OrgId| match principal.grant_map() {
        None => target == root_of(tenant.id()),
        Some(map) => {
            map.get(permission.name()).is_some_and(|grants| grants.iter().any(|g| g.org == target))
        }
    };
    let mut branch = Vec::new();
    for candidate in units {
        // Nút luôn nằm trong nhánh của chính nó (cả gốc khi chưa dựng cây: closure chưa có dòng).
        if *candidate == unit
            || OrgTree::is_within(read, tenant.id(), *candidate, &[unit]).await.unwrap()
        {
            branch.push(*candidate);
        }
    }
    match (inherited, below) {
        (true, false) => passes(unit).await,
        (false, false) => held_at(unit) && principal.has(&permission),
        (true, true) => {
            for candidate in &branch {
                if passes(*candidate).await {
                    return true;
                }
            }
            false
        }
        (false, true) => {
            branch.iter().any(|candidate| held_at(*candidate)) && principal.has(&permission)
        }
    }
}
