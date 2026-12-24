//! Ai giữ một permission ở một nút (`PermissionHolders`): quyền trực tiếp, kế thừa, không có; cấm; tài khoản khoá, người
//! dùng cuối, tài khoản dịch vụ; role đòi MFA; role đủ điều kiện và lần kích hoạt; hai khách tách biệt; phân trang;
//! và test đối chiếu với `require_at` thật trên dữ liệu sinh ngẫu nhiên (`oracle`). Cả SQLite và Postgres.

mod bulk;
mod member_tests;
mod mfa_policy;
mod oracle;
mod reach_tests;

use std::collections::BTreeSet;

use autoxide_kernel::access::{Permission, Principal, Realm, ScopedPermission};
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::{Holder, HolderKind, HolderQuery, PermissionHolders as _};
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::role::activation::{ACTIVE, ActivationRow};
use crate::role::entity::{RolePermissionRow, RoleRow, UserRoleRow};
use crate::testing::Services;
use crate::user::entity::UserRow;

const NOTES_READ: Permission = ScopedPermission::new("notes.read", "Read notes.").permission();
const NOTES_WRITE: Permission = Permission::new("notes.write", "Write notes.");

/// Một role: (permission, độ sâu hay `deny`), có đòi MFA không, có toàn quyền không.
struct RoleSpec<'a> {
    rules: &'a [(&'a str, &'a str)],
    mfa: bool,
    all: bool,
}

fn role<'a>(rules: &'a [(&'a str, &'a str)]) -> RoleSpec<'a> {
    RoleSpec { rules, mfa: false, all: false }
}

async fn make_role(tenant: &TenantContext, spec: RoleSpec<'_>) -> Uuid {
    let id = Uuid::now_v7();
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(RoleRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            name: format!("role-{id}"),
            description: String::new(),
            all_permissions: spec.all,
            requires_mfa: spec.mfa,
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
        })
        .exec()
        .await
        .unwrap();
    for (permission, scope) in spec.rules {
        let (effect, scope) = if *scope == "deny" { ("deny", "tenant") } else { ("allow", *scope) };
        write
            .insert(RolePermissionRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                role_id: id,
                permission: (*permission).to_owned(),
                scope: scope.to_owned(),
                effect: effect.to_owned(),
            })
            .exec()
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    id
}

/// Một tài khoản: vùng (`staff` / `end_user`), loại (`person` / `service`), có bị khoá không.
async fn make_user(tenant: &TenantContext, realm: &str, kind: &str, disabled: bool) -> Uuid {
    let id = Uuid::now_v7();
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(UserRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            email: format!("{id}@example.com"),
            name: "U".to_owned(),
            password_hash: None,
            disabled_at: disabled.then(Timestamp::now),
            email_verified_at: None,
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
            last_sign_in_at: None,
            search_text: String::new(),
            name_folded: "u".to_owned(),
            locale: None,
            time_zone: None,
            realm: realm.to_owned(),
            kind: kind.to_owned(),
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
    id
}

async fn person(tenant: &TenantContext) -> Uuid {
    make_user(tenant, "staff", "person", false).await
}

/// Membership của `user` với `role` ở `unit` (`None`: cột NULL — nút gốc).
async fn member(
    tenant: &TenantContext,
    user: Uuid,
    role: Uuid,
    unit: Option<OrgId>,
    eligible: bool,
    conditions: Option<&str>,
) {
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(UserRoleRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id: user,
            role_id: role,
            org_id: unit.map(|unit| unit.as_uuid()),
            created_at: Timestamp::now(),
            conditions: conditions.map(str::to_owned),
            eligible,
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Lần kích hoạt của (người, role, nút) với trạng thái `status`, bắt đầu từ `from`, hết hạn lúc `until`.
async fn activation(
    tenant: &TenantContext,
    (user, role, unit): (Uuid, Uuid, OrgId),
    status: &str,
    from: Timestamp,
    until: Timestamp,
) {
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(ActivationRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id: user,
            role_id: role,
            org_id: unit.as_uuid(),
            reason: "test".to_owned(),
            minutes: 60,
            status: status.to_owned(),
            approval_id: None,
            decided_by: None,
            starts_at: Some(from),
            expires_at: Some(until),
            ended_at: None,
            created_at: from,
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Yếu tố thứ hai: TOTP (đã xác nhận hay chưa) hay passkey.
async fn second_factor(tenant: &TenantContext, user: Uuid, kind: &str) {
    let write = tenant.db().begin_write().await.unwrap();
    let key = TenantKey::new(tenant.id());
    if kind == "passkey" {
        write
            .insert(crate::passkey::entity::PasskeyRow {
                id: Uuid::now_v7(),
                tenant_id: key,
                user_id: user,
                credential_id: Uuid::now_v7().as_bytes().to_vec(),
                user_handle: user.as_bytes().to_vec(),
                static_state: Vec::new(),
                dynamic_state: Vec::new(),
                name: "key".to_owned(),
                created_at: Timestamp::now(),
                last_used_at: None,
                aaguid: None,
            })
            .exec()
            .await
            .unwrap();
    } else {
        write
            .insert(crate::mfa::entity::TotpRow {
                id: Uuid::now_v7(),
                tenant_id: key,
                user_id: user,
                secret: "secret".to_owned(),
                confirmed_at: (kind == "totp").then(Timestamp::now),
                last_used_step: None,
                created_at: Timestamp::now(),
                failed_attempts: 0,
                locked_until: None,
            })
            .exec()
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
}

/// Cây của khách: gốc, rồi mỗi nút trong `parents` (chỉ số nút cha trong danh sách, 0 là gốc). Trả mọi nút, gốc đầu.
async fn tree(services: &Services, tenant: TenantId, parents: &[usize]) -> Vec<OrgId> {
    let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
    let mut units = vec![OrgTree::insert_root(&write, tenant).await.unwrap()];
    for parent in parents {
        let unit = OrgId::from_uuid(Uuid::now_v7());
        OrgTree::insert(&write, tenant, unit, units[*parent], 16).await.unwrap();
        units.push(unit);
    }
    write.commit().await.unwrap();
    units
}

fn other_tenant(services: &Services) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::now_v7()),
        "other",
        "Other",
        TenantStatus::Active,
        MAIN_PLACEMENT,
        services.database.clone(),
    )
}

/// Mọi người giữ theo `query`, đọc từng trang `limit` người (thứ tự tăng dần theo id).
async fn all_holders(
    services: &Services,
    tenant: &TenantContext,
    query: HolderQuery,
    allowed: Option<&BTreeSet<String>>,
    limit: u32,
) -> Vec<Holder> {
    let catalog = services.roles.catalog();
    let mut found = Vec::new();
    let mut page = PageRequest::first(limit, Order::Asc);
    loop {
        let got =
            crate::role::holders(tenant, catalog, allowed, &query, &page, false).await.unwrap();
        assert!(got.data.len() <= limit as usize);
        found.extend(got.data.iter().copied());
        match got.data.last() {
            Some(last) if got.pagination.next_cursor.is_some() => {
                page = PageRequest::first(limit, Order::Asc).after(last.user_id);
            }
            _ => break,
        }
    }
    found
}

async fn ids(services: &Services, tenant: &TenantContext, query: HolderQuery) -> BTreeSet<Uuid> {
    all_holders(services, tenant, query, None, 50).await.into_iter().map(|h| h.user_id).collect()
}

fn set(users: &[Uuid]) -> BTreeSet<Uuid> {
    users.iter().copied().collect()
}

#[tokio::test]
async fn truc_tiep_ke_thua_va_khong_co_quyen() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        // gốc → a → a1; gốc → b.
        let units = tree(&services, tenant.id(), &[0, 1, 0]).await;
        let (root, a, a1, b) = (units[0], units[1], units[2], units[3]);
        let unit = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let own = make_role(&tenant, role(&[("notes.read", "own")])).await;
        let subtree = make_role(&tenant, role(&[("notes.read", "subtree")])).await;
        let wide = make_role(&tenant, role(&[("notes.read", "tenant")])).await;
        let admin = make_role(&tenant, RoleSpec { rules: &[], mfa: false, all: true }).await;
        let other = make_role(&tenant, role(&[("auth.users.read", "tenant")])).await;
        let writer = make_role(&tenant, role(&[("notes.write", "unit")])).await;
        let (u_unit, u_own, u_sub, u_wide, u_admin, u_none, u_write) = (
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
        );
        member(&tenant, u_unit, unit, Some(a), false, None).await;
        member(&tenant, u_own, own, Some(a), false, None).await;
        member(&tenant, u_sub, subtree, Some(a), false, None).await;
        member(&tenant, u_wide, wide, Some(b), false, None).await;
        member(&tenant, u_admin, admin, Some(root), false, None).await;
        member(&tenant, u_none, other, Some(a), false, None).await;
        member(&tenant, u_write, writer, Some(a1), false, None).await;

        let at = |unit| HolderQuery::new(NOTES_READ, unit);
        assert_eq!(
            ids(&services, &tenant, at(a)).await,
            set(&[u_unit, u_own, u_sub, u_wide, u_admin]),
            "ở chính nút: mọi độ sâu, cộng `tenant` và toàn quyền"
        );
        assert_eq!(
            ids(&services, &tenant, at(a1)).await,
            set(&[u_sub, u_wide, u_admin]),
            "nút con: chỉ `subtree` của nút cha kế thừa xuống"
        );
        assert_eq!(ids(&services, &tenant, at(b)).await, set(&[u_wide, u_admin]));
        assert_eq!(
            ids(&services, &tenant, at(a).not_inherited()).await,
            set(&[u_unit, u_own, u_sub]),
            "không kế thừa: chỉ membership ở chính nút"
        );
        assert_eq!(ids(&services, &tenant, at(a1).not_inherited()).await, set(&[]));
        assert_eq!(
            ids(&services, &tenant, at(root).not_inherited()).await,
            set(&[u_admin]),
            "toàn quyền ở gốc"
        );
        assert_eq!(
            ids(&services, &tenant, at(a).not_inherited().including_below()).await,
            set(&[u_unit, u_own, u_sub]),
        );
        assert_eq!(
            ids(&services, &tenant, at(root).not_inherited().including_below()).await,
            set(&[u_unit, u_own, u_sub, u_wide, u_admin]),
            "cả nhánh gốc: mọi membership"
        );
        assert_eq!(
            ids(&services, &tenant, at(root).including_below()).await,
            set(&[u_unit, u_own, u_sub, u_wide, u_admin]),
        );
        // Permission không theo nút: grant ở bất kỳ nút nào có hiệu lực cả khách.
        assert_eq!(
            ids(&services, &tenant, HolderQuery::new(NOTES_WRITE, b)).await,
            set(&[u_write, u_admin])
        );
        assert_eq!(
            ids(&services, &tenant, HolderQuery::new(NOTES_WRITE, b).not_inherited()).await,
            set(&[])
        );
        assert_eq!(
            ids(&services, &tenant, HolderQuery::new(NOTES_WRITE, a).including_below()).await,
            set(&[u_write, u_admin])
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cam_khoa_nguoi_dung_cuoi_va_tai_khoan_dich_vu() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let root = tree(&services, tenant.id(), &[]).await[0];
        let reader = make_role(&tenant, role(&[("notes.read", "tenant")])).await;
        let banning = make_role(&tenant, role(&[("notes.read", "deny")])).await;
        let admin = make_role(&tenant, RoleSpec { rules: &[], mfa: false, all: true }).await;
        let plain = person(&tenant).await;
        let banned = person(&tenant).await;
        let banned_admin = person(&tenant).await;
        let locked = make_user(&tenant, "staff", "person", true).await;
        let customer = make_user(&tenant, "end_user", "person", false).await;
        let robot = make_user(&tenant, "staff", "service", false).await;
        for user in [plain, banned, locked, customer, robot] {
            member(&tenant, user, reader, Some(root), false, None).await;
        }
        member(&tenant, banned, banning, Some(root), false, None).await;
        member(&tenant, banned_admin, admin, Some(root), false, None).await;
        // Cấm từ role đủ điều kiện chưa kích hoạt vẫn áp.
        member(&tenant, banned_admin, banning, Some(root), true, None).await;
        // Điều kiện IP của membership: coi như thoả.
        let fenced = person(&tenant).await;
        member(
            &tenant,
            fenced,
            reader,
            Some(root),
            false,
            Some(r#"{"allowed_ips":["203.0.113.0/24"]}"#),
        )
        .await;

        let query = HolderQuery::new(NOTES_READ, root);
        assert_eq!(ids(&services, &tenant, query).await, set(&[plain, fenced]));
        let all = all_holders(&services, &tenant, query.with_service_accounts(), None, 50).await;
        assert_eq!(
            all,
            vec![
                Holder::new(plain, HolderKind::Person),
                Holder::new(robot, HolderKind::Service),
                Holder::new(fenced, HolderKind::Person),
            ]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn role_doi_mfa_va_role_du_dieu_kien() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0, 0]).await;
        let (root, a, b) = (units[0], units[1], units[2]);
        let strict = make_role(
            &tenant,
            RoleSpec { rules: &[("notes.read", "unit")], mfa: true, all: false },
        )
        .await;
        let reader = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let (no_mfa, pending, totp, passkey) = (
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
        );
        for user in [no_mfa, pending, totp, passkey] {
            member(&tenant, user, strict, Some(a), false, None).await;
        }
        second_factor(&tenant, pending, "unconfirmed").await;
        second_factor(&tenant, totp, "totp").await;
        second_factor(&tenant, passkey, "passkey").await;

        let now = Timestamp::now();
        let hour = Duration::from_hours(1);
        let (dormant, active, expired, elsewhere, ended, gone) = (
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
        );
        for user in [dormant, active, expired, elsewhere, ended] {
            member(&tenant, user, reader, Some(a), true, None).await;
        }
        activation(&tenant, (active, reader, a), ACTIVE, now - hour, now + hour).await;
        activation(&tenant, (expired, reader, a), ACTIVE, now - hour - hour, now - hour).await;
        // Kích hoạt cho nút khác, hay đã kết thúc: không mở membership ở `a`.
        member(&tenant, elsewhere, reader, Some(b), true, None).await;
        activation(&tenant, (elsewhere, reader, b), ACTIVE, now - hour, now + hour).await;
        activation(&tenant, (ended, reader, a), "ended", now - hour, now + hour).await;
        // Lần kích hoạt còn hạn nhưng membership đã bị gỡ: không có gì để mở.
        activation(&tenant, (gone, reader, a), ACTIVE, now - hour, now + hour).await;

        let query = HolderQuery::new(NOTES_READ, a);
        assert_eq!(ids(&services, &tenant, query).await, set(&[totp, passkey, active]));
        assert_eq!(
            ids(&services, &tenant, HolderQuery::new(NOTES_READ, b)).await,
            set(&[elsewhere])
        );
        assert_eq!(ids(&services, &tenant, HolderQuery::new(NOTES_READ, root)).await, set(&[]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_khach_tach_biet() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let a = services.tenant.clone();
        let b = other_tenant(&services);
        let root_a = tree(&services, a.id(), &[]).await[0];
        let units_b = tree(&services, b.id(), &[0]).await;
        let mut people = Vec::new();
        for tenant in [&a, &b] {
            let reader = make_role(tenant, role(&[("notes.read", "tenant")])).await;
            let admin = make_role(tenant, RoleSpec { rules: &[], mfa: false, all: true }).await;
            let (one, two) = (person(tenant).await, person(tenant).await);
            member(tenant, one, reader, None, false, None).await;
            member(tenant, two, admin, Some(root_of(tenant.id())), false, None).await;
            people.push(set(&[one, two]));
        }
        assert_eq!(ids(&services, &a, HolderQuery::new(NOTES_READ, root_a)).await, people[0]);
        assert_eq!(ids(&services, &b, HolderQuery::new(NOTES_READ, units_b[1])).await, people[1]);
        // Nút của khách kia: 404 như nút không có, không lộ người của khách đó.
        let error = crate::role::holders(
            &a,
            services.roles.catalog(),
            None,
            &HolderQuery::new(NOTES_READ, units_b[1]),
            &PageRequest::first(10, Order::Asc),
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "org_not_found");
        // Gốc của khách kia cũng không phải nút của khách này.
        let error = crate::role::holders(
            &a,
            services.roles.catalog(),
            None,
            &HolderQuery::new(NOTES_READ, root_of(b.id())),
            &PageRequest::first(10, Order::Asc),
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "org_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn phan_trang_rao_va_permission_la() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let root = tree(&services, tenant.id(), &[]).await[0];
        let reader = make_role(&tenant, role(&[("notes.read", "tenant")])).await;
        let mut people = Vec::new();
        for _ in 0..5 {
            let user = person(&tenant).await;
            member(&tenant, user, reader, Some(root), false, None).await;
            people.push(user);
        }
        let query = HolderQuery::new(NOTES_READ, root);
        let catalog = services.roles.catalog();
        let first = crate::role::holders(
            &tenant,
            catalog,
            None,
            &query,
            &PageRequest::first(2, Order::Asc).counted(),
            false,
        )
        .await
        .unwrap();
        assert_eq!(first.pagination.total, Some(5));
        assert_eq!(first.data.iter().map(|h| h.user_id).collect::<Vec<_>>(), people[..2]);
        let walked: Vec<Uuid> = all_holders(&services, &tenant, query, None, 2)
            .await
            .into_iter()
            .map(|h| h.user_id)
            .collect();
        assert_eq!(walked, people);
        let newest = crate::role::holders(
            &tenant,
            catalog,
            None,
            &query,
            &PageRequest::first(2, Order::Desc),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            newest.data.iter().map(|h| h.user_id).collect::<Vec<_>>(),
            vec![people[4], people[3]]
        );
        let after = PageRequest::first(2, Order::Desc).after(people[3]);
        let older =
            crate::role::holders(&tenant, catalog, None, &query, &after, false).await.unwrap();
        assert_eq!(
            older.data.iter().map(|h| h.user_id).collect::<Vec<_>>(),
            vec![people[2], people[1]]
        );

        // Rào của khách không có permission: không ai giữ.
        let allowed: BTreeSet<String> = ["notes.write".to_owned()].into();
        assert!(all_holders(&services, &tenant, query, Some(&allowed), 10).await.is_empty());
        let allowed: BTreeSet<String> = ["notes.read".to_owned()].into();
        assert_eq!(all_holders(&services, &tenant, query, Some(&allowed), 10).await.len(), 5);
        // Permission không module nào khai: không ai giữ.
        let unknown = Permission::new("ghost.read", "Read notes.");
        assert!(
            all_holders(&services, &tenant, HolderQuery::new(unknown, root), None, 10)
                .await
                .is_empty()
        );
        // Nút không có.
        let missing = HolderQuery::new(NOTES_READ, OrgId::from_uuid(Uuid::now_v7()));
        let error = crate::role::holders(
            &tenant,
            catalog,
            None,
            &missing,
            &PageRequest::first(2, Order::Asc),
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "org_not_found");
        // Khách tạm khoá: lỗi như request.
        let suspended = TenantContext::new(
            tenant.id(),
            "default",
            "Default",
            TenantStatus::Suspended,
            MAIN_PLACEMENT,
            services.database.clone(),
        );
        let error = crate::role::holders(
            &suspended,
            catalog,
            None,
            &query,
            &PageRequest::first(2, Order::Asc),
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "tenant_suspended");
        // Qua bản cài module công bố (rào của khách lấy từ service rào quyền).
        let provider = crate::holders::Holders {
            roles: services.roles.clone(),
            guardrails: crate::testing::guardrails(&services),
        };
        let page =
            provider.holders(&tenant, &query, &PageRequest::first(10, Order::Asc)).await.unwrap();
        assert_eq!(page.data.len(), 5);
    })
    .await
    .unwrap();
}

/// Quyền thật của một người như khi chạy nền (`principal_of` của bộ xác thực): tài khoản còn hoạt động, nhân sự, điều
/// kiện membership coi như thoả, trong rào của khách. `None`: không có quyền gì.
async fn real_principal(
    services: &Services,
    tenant: &TenantContext,
    user: Uuid,
    allowed: Option<&BTreeSet<String>>,
) -> Option<Principal> {
    let (account, principal) =
        services.roles.user_principal_for(tenant, user, None).await.unwrap()?;
    (account.is_active() && account.realm != Realm::EndUser)
        .then(|| principal.within(allowed, services.roles.catalog()))
}

/// Role toàn quyền chỉ có dòng cấm: câu dựng quyền thật không cho gì (dòng cấm đi trước "toàn quyền") — không được
/// liệt kê cho permission nào. Có thêm một dòng cấp (hay không có dòng nào): toàn quyền, trừ phần bị cấm.
#[tokio::test]
async fn role_toan_quyen_chi_co_dong_cam() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let root = tree(&services, tenant.id(), &[]).await[0];
        let deny_only = make_role(
            &tenant,
            RoleSpec { rules: &[("notes.read", "deny")], mfa: false, all: true },
        )
        .await;
        let mixed = make_role(
            &tenant,
            RoleSpec {
                rules: &[("notes.read", "deny"), ("auth.users.read", "unit")],
                mfa: false,
                all: true,
            },
        )
        .await;
        let (only, both) = (person(&tenant).await, person(&tenant).await);
        member(&tenant, only, deny_only, None, false, None).await;
        member(&tenant, both, mixed, Some(root), false, None).await;
        for permission in
            [NOTES_READ, NOTES_WRITE, Permission::new("auth.users.read", "Read users.")]
        {
            let listed = ids(&services, &tenant, HolderQuery::new(permission, root)).await;
            for user in [only, both] {
                let real = real_principal(&services, &tenant, user, None).await.unwrap();
                assert_eq!(
                    listed.contains(&user),
                    real.require(&permission).is_ok(),
                    "{}",
                    permission.name()
                );
            }
        }
        assert_eq!(
            ids(&services, &tenant, HolderQuery::new(NOTES_WRITE, root)).await,
            set(&[both])
        );
        assert_eq!(ids(&services, &tenant, HolderQuery::new(NOTES_READ, root)).await, set(&[]));
    })
    .await
    .unwrap();
}

/// Bên gọi đưa `notes.read` như permission không theo nút: vẫn tính theo khai báo (theo nút) trong danh mục.
#[tokio::test]
async fn theo_nut_hay_khong_lay_tu_khai_bao() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0, 0]).await;
        let unit = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let user = person(&tenant).await;
        member(&tenant, user, unit, Some(units[1]), false, None).await;
        let loose = Permission::new("notes.read", "Read notes.");
        assert_eq!(ids(&services, &tenant, HolderQuery::new(loose, units[2])).await, set(&[]));
        assert_eq!(ids(&services, &tenant, HolderQuery::new(loose, units[1])).await, set(&[user]));
    })
    .await
    .unwrap();
}

/// Khách chưa dựng cây tổ chức (chưa có cả dòng gốc trong closure): mọi độ sâu ở gốc — cả `subtree` — qua kiểm quyền
/// thật ở gốc (kernel coi gốc là nhánh của chính nó kể cả khi chưa dựng cây); kết quả trùng đúng như vậy.
#[tokio::test]
async fn khach_chua_dung_cay() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = other_tenant(&services);
        let root = root_of(tenant.id());
        let read = tenant.db().read_latest();
        let mut users = Vec::new();
        for scope in ["own", "unit", "subtree", "tenant"] {
            let granted = make_role(&tenant, role(&[("notes.read", scope)])).await;
            // Membership ở gốc ghi NULL hay ghi rõ id gốc: như nhau.
            for place in [None, Some(root)] {
                let user = person(&tenant).await;
                member(&tenant, user, granted, place, false, None).await;
                users.push(user);
            }
        }
        let listed = ids(&services, &tenant, HolderQuery::new(NOTES_READ, root)).await;
        let below =
            ids(&services, &tenant, HolderQuery::new(NOTES_READ, root).including_below()).await;
        for user in &users {
            let real = real_principal(&services, &tenant, *user, None).await.unwrap();
            let passes = real
                .require_at(&read, &NOTES_READ, autoxide_kernel::access::OrgTarget::unowned(root))
                .await
                .is_ok();
            assert_eq!(listed.contains(user), passes);
            assert_eq!(below.contains(user), passes);
        }
        assert_eq!(listed, set(&users));
        assert_eq!(
            ids(&services, &tenant, HolderQuery::new(NOTES_READ, root).not_inherited()).await,
            set(&users),
            "không kế thừa: tính theo nơi giữ grant"
        );
    })
    .await
    .unwrap();
}
