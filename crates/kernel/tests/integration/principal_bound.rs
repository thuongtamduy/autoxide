//! `Principal::bounded_by` giữ cả phạm vi: quyền hiện tại bị cắt theo nút và độ
//! sâu của bản chụp, không chỉ theo tên permission. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::access::PermissionCatalog;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const READ: Permission = ScopedPermission::new("demo.read", "Read records.").permission();
const WRITE: Permission = ScopedPermission::new("demo.write", "Write records.").permission();
const EXPORT: Permission = Permission::new("demo.export", "Export records.");

fn org() -> OrgId {
    OrgId::from_uuid(Uuid::now_v7())
}

fn grants(principal: &Principal, permission: &Permission) -> Vec<Grant> {
    let mut list =
        principal.grant_map().unwrap().get(permission.name()).cloned().unwrap_or_default();
    list.sort_by_key(|grant| (grant.org.as_uuid(), grant.scope));
    list
}

#[tokio::test]
async fn gioi_han_giu_ca_pham_vi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let catalog = PermissionCatalog::new(vec![("demo", vec![READ, WRITE, EXPORT])]).unwrap();
        // Cây: gốc → a → a1; gốc → b.
        let root = root_of(DEFAULT_TENANT);
        let (a, a1, b) = (org(), org(), org());
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a1, a, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let user = Uuid::now_v7();
        let g = |permission: &Permission, org, scope| {
            (permission.name().to_owned(), Grant::new(org, scope))
        };

        // Lúc lưu: đọc cả nhánh a, ghi đúng nút a1, xuất (không theo nút) ở b.
        let limit = Principal::with_grants(
            user,
            [g(&READ, a, Scope::Subtree), g(&WRITE, a1, Scope::Unit), g(&EXPORT, b, Scope::Tenant)],
        );
        // Bây giờ: được nới lên toàn khách, thêm grant ở b, và một permission mới.
        let now = Principal::with_grants(
            user,
            [
                g(&READ, root, Scope::Tenant),
                g(&WRITE, a, Scope::Subtree),
                g(&WRITE, b, Scope::Unit),
                g(&EXPORT, root, Scope::Tenant),
                ("demo.purge".to_owned(), Grant::new(root, Scope::Tenant)),
            ],
        );
        let bounded = now.clone().bounded_by(&tenant, &limit, &catalog).await.unwrap();
        assert_eq!(
            grants(&bounded, &READ),
            vec![Grant::new(a, Scope::Subtree)],
            "no wider than then"
        );
        assert_eq!(
            grants(&bounded, &WRITE),
            vec![Grant::new(a1, Scope::Unit)],
            "b dropped, a1 kept"
        );
        // Permission không theo nút: có ở cả hai bên là đủ, nhưng lúc lưu chưa ở gốc thì bây giờ cũng không ở gốc.
        assert_eq!(grants(&bounded, &EXPORT), vec![Grant::new(b, Scope::Tenant)]);
        assert!(!bounded.allows("demo.purge"), "nothing the snapshot lacked");
        assert_eq!(bounded.user_id(), user);

        // Bây giờ hẹp hơn lúc lưu: giữ phần hẹp hiện tại (sức mạnh = min của hai lúc).
        let narrower =
            Principal::with_grants(user, [g(&READ, a1, Scope::Unit), g(&WRITE, b, Scope::Unit)]);
        let bounded = narrower.bounded_by(&tenant, &limit, &catalog).await.unwrap();
        assert_eq!(grants(&bounded, &READ), vec![Grant::new(a1, Scope::Unit)]);
        assert!(!bounded.allows(WRITE.name()), "write at b only: apart from a1");
        // `own` là bản ghi của chính người đó ở MỌI đơn vị (không riêng a1): bản chụp chỉ phủ nhánh a thì không giữ
        // được (phần giao "bản ghi của mình trong nhánh a" không viết được thành một grant — bỏ, phía chặt); bản chụp
        // cũng `own` ở a1, hay cả khách, thì giữ.
        let own = Principal::with_grants(user, [g(&READ, a1, Scope::Own)]);
        let bounded = own.clone().bounded_by(&tenant, &limit, &catalog).await.unwrap();
        assert!(!bounded.allows(READ.name()), "own reaches records outside a");
        let same = Principal::with_grants(user, [g(&READ, a1, Scope::Own)]);
        let bounded = own.clone().bounded_by(&tenant, &same, &catalog).await.unwrap();
        assert_eq!(grants(&bounded, &READ), vec![Grant::new(a1, Scope::Own)]);
        let wide = Principal::with_grants(user, [g(&READ, root, Scope::Tenant)]);
        let bounded = own.bounded_by(&tenant, &wide, &catalog).await.unwrap();
        assert_eq!(grants(&bounded, &READ), vec![Grant::new(a1, Scope::Own)]);
        // `own` của NGƯỜI KHÁC không giữ được `own` của mình (bản ghi của hai người khác nhau).
        let other = Principal::with_grants(Uuid::now_v7(), [g(&READ, a1, Scope::Own)]);
        let mine = Principal::with_grants(user, [g(&READ, a1, Scope::Own)]);
        let bounded = mine.bounded_by(&tenant, &other, &catalog).await.unwrap();
        assert!(!bounded.allows(READ.name()));

        // Người có mọi quyền bị cắt về đúng bản chụp; bản chụp "mọi quyền" không cắt gì.
        let admin = Principal::with_all_permissions(user);
        let bounded = admin.bounded_by(&tenant, &limit, &catalog).await.unwrap();
        assert_eq!(grants(&bounded, &READ), vec![Grant::new(a, Scope::Subtree)]);
        assert!(!bounded.has_all_permissions());
        let unbounded = now
            .clone()
            .bounded_by(&tenant, &Principal::with_all_permissions(user), &catalog)
            .await
            .unwrap();
        assert_eq!(unbounded, now);
    })
    .await
    .unwrap();
}

// `require_at_root` cho qua trên phần chung khi và chỉ khi cả hai bên đều qua, với mọi cặp độ sâu và cả hai loại permission;
// và phần chung không bao giờ rộng hơn một trong hai bên.
#[tokio::test]
async fn phan_chung_o_goc_chi_khi_ca_hai_ben_o_goc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let catalog = PermissionCatalog::new(vec![("demo", vec![READ, WRITE, EXPORT])]).unwrap();
        let root = root_of(DEFAULT_TENANT);
        let a = org();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let user = Uuid::now_v7();
        let depths = [Scope::Own, Scope::Unit, Scope::Subtree, Scope::Tenant];
        for permission in [READ, EXPORT] {
            let held = |org, scope| {
                Principal::with_grants(
                    user,
                    [(permission.name().to_owned(), Grant::new(org, scope))],
                )
            };
            for (one, other) in depths.iter().flat_map(|one| depths.map(|other| (*one, other))) {
                for (now, then) in [
                    (held(root, one), held(a, other)),
                    (held(a, one), held(root, other)),
                    (held(root, one), held(root, other)),
                    (held(a, one), held(a, other)),
                ] {
                    let bounded = now.clone().bounded_by(&tenant, &then, &catalog).await.unwrap();
                    let on_root = |side: &Principal| side.require_at_root(&permission).is_ok();
                    assert!(
                        !on_root(&bounded) || (on_root(&now) && on_root(&then)),
                        "{now:?} within {then:?}: {bounded:?}"
                    );
                    if on_root(&now) && on_root(&then) && bounded.allows(permission.name()) {
                        assert!(on_root(&bounded), "{now:?} within {then:?}: {bounded:?}");
                    }
                    // Hẹp hơn cả hai: lấy phần chung lần nữa với từng bên thì không đổi. Trừ `own`: phép so chỉ nhận hai grant
                    // `own` ở cùng một nút, nên ở đó chỉ so nút và độ sâu.
                    let own = grants(&bounded, &permission).iter().any(|g| g.scope == Scope::Own);
                    if own {
                        assert!(one == Scope::Own || other == Scope::Own);
                        continue;
                    }
                    for side in [&now, &then] {
                        let again =
                            bounded.clone().bounded_by(&tenant, side, &catalog).await.unwrap();
                        assert_eq!(
                            grants(&again, &permission),
                            grants(&bounded, &permission),
                            "{bounded:?} is wider than {side:?}"
                        );
                    }
                }
            }
        }
    })
    .await
    .unwrap();
}

// Không có catalog (`Extras::permissions` chưa đặt, `within_requested` dựng catalog rỗng): mọi permission đều
// tính là theo phạm vi, đúng như doc — grant vẫn bị cắt theo nút của bản chụp, không được giữ nguyên toàn khách.
#[tokio::test]
async fn catalog_rong_coi_moi_permission_la_theo_pham_vi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let empty = PermissionCatalog::new(Vec::new()).unwrap();
        let root = root_of(DEFAULT_TENANT);
        let a = org();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let user = Uuid::now_v7();
        let limit =
            Principal::with_grants(user, [(EXPORT.name().to_owned(), Grant::new(a, Scope::Unit))]);
        let now = Principal::with_grants(
            user,
            [(EXPORT.name().to_owned(), Grant::new(root, Scope::Tenant))],
        );
        let bounded = now.bounded_by(&tenant, &limit, &empty).await.unwrap();
        // `EXPORT` không phải `ScopedPermission`, nhưng catalog không biết tên đó → coi là theo phạm vi → cắt về nút `a`.
        assert_eq!(grants(&bounded, &EXPORT), vec![Grant::new(a, Scope::Unit)]);
    })
    .await
    .unwrap();
}

// Rào nút của API key (`fence`) đi theo mọi phép hỏi "tới được đâu": `bounded_by` giữ rào hẹp hơn của hai bên (bản
// chụp của key có rào thì kết quả không thoát rào, kể cả khi bản chụp có mọi quyền); `reaches` không cho nút ngoài rào
// dù chủ key có quyền toàn khách; `default_unit` của key có rào chọn nút rào thay vì gốc khách.
#[tokio::test]
async fn rao_nut_cua_key_di_theo_bounded_by_reaches_default_unit() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let catalog = PermissionCatalog::new(vec![("demo", vec![READ, WRITE, EXPORT])]).unwrap();
        // Cây: gốc → a → a1; gốc → b.
        let root = root_of(DEFAULT_TENANT);
        let (a, a1, b) = (org(), org(), org());
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a1, a, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let user = Uuid::now_v7();
        let everywhere = Principal::with_all_permissions(user);

        // bounded_by: bản chụp rào ở a, người hiện tại không rào → rào a; người hiện tại rào hẹp hơn (a1) → giữ a1;
        // hai rào rời nhau (b và a) → không còn grant nào.
        for limit in [
            everywhere.clone().with_fence(a),
            Principal::new(user, ["demo.read".to_owned()]).with_fence(a),
        ] {
            let bounded = everywhere.clone().bounded_by(&tenant, &limit, &catalog).await.unwrap();
            assert_eq!(bounded.fence(), Some(a));
            let inner = everywhere
                .clone()
                .with_fence(a1)
                .bounded_by(&tenant, &limit, &catalog)
                .await
                .unwrap();
            assert_eq!(inner.fence(), Some(a1));
            let apart = everywhere
                .clone()
                .with_fence(b)
                .bounded_by(&tenant, &limit, &catalog)
                .await
                .unwrap();
            assert!(apart.grant_map().is_some_and(|map| map.is_empty()), "{apart:?}");
        }

        // reaches: chủ key có quyền toàn khách, key rào ở a → a1 có, b không.
        let read = autoxide_testkit::all_tenants(app.database()).read();
        let key = everywhere.clone().with_fence(a);
        assert!(key.reaches(&read, a1).await.unwrap());
        assert!(!key.reaches(&read, b).await.unwrap());
        let scoped = Principal::with_grants(
            user,
            [(READ.name().to_owned(), Grant::new(root, Scope::Tenant))],
        )
        .with_fence(a);
        assert!(!scoped.reaches(&read, b).await.unwrap());
        assert!(everywhere.reaches(&read, b).await.unwrap());

        // default_unit: quyền toàn khách + rào a → a (gốc nằm ngoài rào).
        assert_eq!(key.default_unit(&read, &WRITE).await.unwrap(), a);
        assert_eq!(everywhere.default_unit(&read, &WRITE).await.unwrap(), root);
    })
    .await
    .unwrap();
}
