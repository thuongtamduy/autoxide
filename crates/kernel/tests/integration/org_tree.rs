//! Cây tổ chức và quyền theo độ sâu: bảng tổ
//! tiên – con cháu luôn khớp với cây, không tạo được vòng, độ sâu có giới hạn, khoá một nút thì cả
//! nhánh ngừng ghi, và `Principal` lọc đúng theo `own` / `unit` / `subtree` / `tenant`. Chạy trên
//! cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, MAIN_PLACEMENT, TenantStatus, nearest};
use autoxide_testkit::register_tenant_tables;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const MAX_DEPTH: u8 = 8;
const READ: Permission = ScopedPermission::new("demo.read", "Read records.").permission();
const SETTINGS: Permission = Permission::new("demo.settings", "Change settings of the tenant.");

// Bảng tên `kernel_…` vì crate đang biên dịch là `autoxide-kernel` (derive kiểm tiền tố).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_org_record", scope = tenant)]
struct Demo {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    owner_id: Uuid,
    name: String,
}

fn default_tenant(database: &Database) -> TenantContext {
    TenantContext::new(
        DEFAULT_TENANT,
        "default".to_owned(),
        "Default".to_owned(),
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

/// Cây mẫu: gốc → A, B (anh em) → A1 dưới A.
struct Tree {
    database: Database,
    root: OrgId,
    a: OrgId,
    b: OrgId,
    a1: OrgId,
}

fn org() -> OrgId {
    OrgId::from_uuid(Uuid::now_v7())
}

async fn add(
    database: &Database,
    id: OrgId,
    parent: OrgId,
) -> Result<(), autoxide_kernel::error::Error> {
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await?;
    OrgTree::insert(&transaction, DEFAULT_TENANT, id, parent, MAX_DEPTH).await?;
    transaction.commit().await?;
    Ok(())
}

async fn relocate(
    database: &Database,
    id: OrgId,
    parent: OrgId,
) -> Result<(), autoxide_kernel::error::Error> {
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await?;
    OrgTree::move_subtree(&transaction, DEFAULT_TENANT, id, parent, MAX_DEPTH).await?;
    transaction.commit().await?;
    Ok(())
}

async fn tree(test: &TestDatabase) -> (TestApp, Tree) {
    let app = TestApp::builder(test).build().await.unwrap();
    let database = app.database().clone();
    let transaction = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&transaction, DEFAULT_TENANT).await.unwrap();
    assert_eq!(
        OrgTree::insert_root(&transaction, DEFAULT_TENANT).await.unwrap(),
        root,
        "chạy lại được"
    );
    transaction.commit().await.unwrap();
    assert_eq!(root, root_of(DEFAULT_TENANT));
    let (a, b, a1) = (org(), org(), org());
    add(&database, a, root).await.unwrap();
    add(&database, b, root).await.unwrap();
    add(&database, a1, a).await.unwrap();
    (app, Tree { database, root, a, b, a1 })
}

async fn create_records(database: &Database) {
    register_tenant_tables(&["kernel_t_org_record"]);
    let all = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    all.sql(
        "CREATE TABLE kernel_t_org_record (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
         org_id uuid NOT NULL, owner_id uuid NOT NULL, name varchar(100) NOT NULL)",
    )
    .execute()
    .await
    .unwrap();
    all.commit().await.unwrap();
}

async fn insert_record(database: &Database, org: OrgId, owner: Uuid, name: &str) {
    let row = Demo {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(DEFAULT_TENANT),
        org_id: org.as_uuid(),
        owner_id: owner,
        name: name.to_owned(),
    };
    let write = default_tenant(database).db().begin_write().await.unwrap();
    write.insert(row).exec().await.unwrap();
    write.commit().await.unwrap();
}

/// Như `insert_record`, trong transaction ghi của handle mọi khách (cùng transaction với hàm kernel kiểm quyền).
async fn insert_record_in(
    transaction: &autoxide_kernel::db::AllTenantsTx,
    org: OrgId,
    owner: Uuid,
    name: &str,
) {
    transaction
        .sql(
            "INSERT INTO kernel_t_org_record (id, tenant_id, org_id, owner_id, name) \
             VALUES (:id, :tenant_id, :org_id, :owner_id, :name)",
        )
        .bind("id", Uuid::now_v7())
        .bind("tenant_id", DEFAULT_TENANT.as_uuid())
        .bind("org_id", org.as_uuid())
        .bind("owner_id", owner)
        .bind("name", name.to_owned())
        .execute()
        .await
        .unwrap();
}

async fn visible(
    database: &Database,
    principal: &Principal,
    permission: &Permission,
) -> BTreeSet<String> {
    let condition = principal.scope(permission, Demo::ORG_ID, Some(Demo::OWNER_ID)).unwrap();
    default_tenant(database)
        .db()
        .read()
        .find::<Demo>()
        .filter(condition)
        .order_asc(Demo::NAME)
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.name)
        .collect()
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

fn member(user: Uuid, permission: &Permission, org: OrgId, scope: Scope) -> Principal {
    Principal::with_grants(user, [(permission.name().to_owned(), Grant::new(org, scope))])
}

#[test]
fn nearest_lay_to_tien_gan_nhat() {
    let (root, a, a1, b) = (org(), org(), org(), org());
    let lineage = [a1, a, root];
    assert_eq!(
        nearest(&lineage, [(root, "UTC"), (a, "Asia/Ho_Chi_Minh")]),
        Some((a, "Asia/Ho_Chi_Minh"))
    );
    assert_eq!(nearest(&lineage, [(a1, 1), (root, 2), (a, 3)]), Some((a1, 1)), "chính nút trước");
    assert_eq!(nearest(&lineage, [(b, 1)]), None, "nút ngoài chuỗi không tính");
    assert_eq!(nearest(&lineage, Vec::<(OrgId, u8)>::new()), None);
}

#[tokio::test]
async fn do_sau_quyet_dinh_dieu_kien_loc() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        create_records(&tree.database).await;
        let (ann, bob, cat) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let write = &tree.database;
        insert_record(write, tree.root, ann, "root-ann").await;
        insert_record(write, tree.a, bob, "a-bob").await;
        insert_record(write, tree.a1, ann, "a1-ann").await;
        insert_record(write, tree.b, cat, "b-cat").await;
        let database = &tree.database;

        // Từng ô của bảng nghĩa (membership của Ann ở A).
        let own = member(ann, &READ, tree.a, Scope::Own);
        assert_eq!(
            visible(database, &own, &READ).await,
            names(&["a1-ann", "root-ann"]),
            "own: bản ghi của mình ở mọi nút"
        );
        let unit = member(ann, &READ, tree.a, Scope::Unit);
        assert_eq!(visible(database, &unit, &READ).await, names(&["a-bob"]), "unit: đúng nút A");
        let subtree = member(ann, &READ, tree.a, Scope::Subtree);
        assert_eq!(
            visible(database, &subtree, &READ).await,
            names(&["a-bob", "a1-ann"]),
            "subtree: A và A1"
        );
        let tenant = member(ann, &READ, tree.a, Scope::Tenant);
        assert_eq!(
            visible(database, &tenant, &READ).await,
            names(&["a-bob", "a1-ann", "b-cat", "root-ann"])
        );
        let admin = Principal::with_all_permissions(ann);
        assert_eq!(visible(database, &admin, &READ).await.len(), 4);

        // Hợp nhiều grant: unit ở B + subtree ở A.
        let both = Principal::with_grants(
            ann,
            [
                (READ.name().to_owned(), Grant::new(tree.b, Scope::Unit)),
                (READ.name().to_owned(), Grant::new(tree.a, Scope::Subtree)),
            ],
        );
        assert_eq!(visible(database, &both, &READ).await, names(&["a-bob", "a1-ann", "b-cat"]));

        // Không có grant: lỗi, không phải danh sách rỗng.
        let none = Principal::new(ann, []);
        let error = none
            .scope(&READ, Demo::ORG_ID, None::<autoxide_kernel::db::Col<Demo, Uuid>>)
            .unwrap_err();
        assert_eq!(error.code(), "permission_denied");

        // Kiểm một bản ghi: cùng nghĩa.
        let read = autoxide_testkit::all_tenants(database).read();
        let at = |org: OrgId, owner: Uuid| OrgTarget::owned(org, Some(owner));
        assert!(own.require_at(&read, &READ, at(tree.b, ann)).await.is_ok(), "own: của mình");
        assert_eq!(
            own.require_at(&read, &READ, at(tree.a, bob)).await.unwrap_err().code(),
            "org_out_of_scope"
        );
        assert!(unit.require_at(&read, &READ, at(tree.a, bob)).await.is_ok());
        assert_eq!(
            unit.require_at(&read, &READ, at(tree.a1, bob)).await.unwrap_err().code(),
            "org_out_of_scope"
        );
        assert!(subtree.require_at(&read, &READ, at(tree.a1, bob)).await.is_ok());
        assert_eq!(
            subtree.require_at(&read, &READ, at(tree.b, cat)).await.unwrap_err().code(),
            "org_out_of_scope"
        );
        assert_eq!(
            subtree.require_at(&read, &READ, at(tree.root, ann)).await.unwrap_err().code(),
            "org_out_of_scope",
            "không lên cha"
        );
        assert!(tenant.require_at(&read, &READ, at(tree.b, cat)).await.is_ok());
        assert_eq!(
            none.require_at(&read, &READ, at(tree.a, ann)).await.unwrap_err().code(),
            "permission_denied"
        );
        // Bản ghi không có người sở hữu: `own` hiểu như `unit`.
        assert!(own.require_at(&read, &READ, OrgTarget::unowned(tree.a)).await.is_ok());
        assert!(own.require_at(&read, &READ, OrgTarget::unowned(tree.b)).await.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_rao_api_key_cat_quyen() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        create_records(&tree.database).await;
        let ann = Uuid::now_v7();
        for (org, name) in [(tree.root, "root"), (tree.a, "a"), (tree.a1, "a1"), (tree.b, "b")] {
            insert_record(&tree.database, org, ann, name).await;
        }
        let key = Principal::with_all_permissions(ann).with_fence(tree.a);
        assert_eq!(key.fence(), Some(tree.a));
        assert_eq!(
            visible(&tree.database, &key, &READ).await,
            names(&["a", "a1"]),
            "admin qua key gắn A chỉ thấy nhánh A"
        );
        let read = autoxide_testkit::all_tenants(&tree.database).read();
        assert!(key.require_at(&read, &READ, OrgTarget::unowned(tree.a1)).await.is_ok());
        assert_eq!(
            key.require_at(&read, &READ, OrgTarget::unowned(tree.b)).await.unwrap_err().code(),
            "org_out_of_scope"
        );
        // Key gắn gốc: không rào.
        let unfenced = Principal::with_all_permissions(ann).with_fence(tree.root);
        assert_eq!(unfenced.fence(), None);
        assert_eq!(visible(&tree.database, &unfenced, &READ).await.len(), 4);
        // Rào cắt cả grant hẹp: subtree ở gốc + rào ở B = chỉ B.
        let narrow = member(ann, &READ, tree.root, Scope::Subtree).with_fence(tree.b);
        assert_eq!(visible(&tree.database, &narrow, &READ).await, names(&["b"]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn permission_khong_scoped_co_hieu_luc_toan_khach() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        let ann = Uuid::now_v7();
        let principal = member(ann, &SETTINGS, tree.a1, Scope::Unit);
        let read = autoxide_testkit::all_tenants(&tree.database).read();
        assert_eq!(principal.default_unit(&read, &SETTINGS).await.unwrap(), tree.root);
        assert!(principal.require_at(&read, &SETTINGS, OrgTarget::unowned(tree.b)).await.is_ok());
        // Permission không scoped: danh sách không bị giới hạn theo nút (mọi bản ghi của khách hiện ra).
        create_records(&tree.database).await;
        for (org, name) in [(tree.root, "root"), (tree.a, "a"), (tree.b, "b")] {
            insert_record(&tree.database, org, ann, name).await;
        }
        let condition = principal
            .scope(&SETTINGS, Demo::ORG_ID, None::<autoxide_kernel::db::Col<Demo, Uuid>>)
            .unwrap();
        let rows = default_tenant(&tree.database)
            .db()
            .read()
            .find::<Demo>()
            .filter(condition)
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 3, "không giới hạn");
        // Permission scoped thì giữ đúng nút.
        let scoped = member(ann, &READ, tree.a1, Scope::Unit);
        assert_eq!(scoped.default_unit(&read, &READ).await.unwrap(), tree.a1);
        assert_eq!(scoped.grant_map().unwrap()[READ.name()], [Grant::new(tree.a1, Scope::Unit)]);
        assert!(principal.require(&SETTINGS).is_ok() && scoped.require(&READ).is_ok());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nut_bi_khoa_thi_ca_nhanh_khong_ghi_duoc() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        let admin = Principal::with_all_permissions(Uuid::now_v7());
        let transaction =
            autoxide_testkit::all_tenants(&tree.database).begin_write().await.unwrap();
        OrgTree::set_writable(&transaction, DEFAULT_TENANT, tree.a, false).await.unwrap();
        transaction.commit().await.unwrap();

        let transaction =
            autoxide_testkit::all_tenants(&tree.database).begin_write().await.unwrap();
        for frozen in [tree.a, tree.a1] {
            let error = admin
                .require_write_at(&transaction, &READ, OrgTarget::unowned(frozen))
                .await
                .unwrap_err();
            assert_eq!(error.code(), "org_frozen", "kể cả admin");
        }
        admin.require_write_at(&transaction, &READ, OrgTarget::unowned(tree.b)).await.unwrap();
        admin.require_write_at(&transaction, &READ, OrgTarget::unowned(tree.root)).await.unwrap();
        // Nút không có trong cây (khách chưa dựng cây cho bản ghi này) coi như ghi được.
        let stranger = org();
        OrgTree::ensure_writable(&transaction, DEFAULT_TENANT, stranger).await.unwrap();
        transaction.commit().await.unwrap();

        // Hỏi nhiều nút một lần: cùng câu trả lời với từng nút, số câu lệnh không theo số nút.
        let every = [tree.root, tree.a, tree.a1, tree.b, stranger];
        let all = autoxide_testkit::all_tenants(&tree.database);
        let read = all.read();
        let frozen = OrgTree::frozen_among(&read, DEFAULT_TENANT, &every).await.unwrap();
        assert_eq!(frozen, [tree.a, tree.a1].into());
        for id in every {
            let alone = OrgTree::ensure_writable_unlocked(&read, DEFAULT_TENANT, id).await;
            assert_eq!(alone.is_err(), frozen.contains(&id));
        }
        let many: Vec<_> = every.into_iter().chain((0..600).map(|_| org())).collect();
        let (again, statements) =
            test.statements(OrgTree::frozen_among(&read, DEFAULT_TENANT, &many)).await;
        assert_eq!((again.unwrap(), statements.len()), (frozen, 2), "500 nút mỗi câu");
        let other = autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7());
        assert!(OrgTree::frozen_among(&read, other, &every).await.unwrap().is_empty());
        assert!(OrgTree::frozen_among(&read, DEFAULT_TENANT, &[]).await.unwrap().is_empty());

        let transaction =
            autoxide_testkit::all_tenants(&tree.database).begin_write().await.unwrap();
        OrgTree::set_writable(&transaction, DEFAULT_TENANT, tree.a, true).await.unwrap();
        OrgTree::ensure_writable(&transaction, DEFAULT_TENANT, tree.a1).await.unwrap();
        transaction.commit().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_tao_duoc_vong() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        let error = relocate(&tree.database, tree.a, tree.a1).await.unwrap_err();
        assert_eq!(error.code(), "org_cycle");
        assert_eq!(relocate(&tree.database, tree.a, tree.a).await.unwrap_err().code(), "org_cycle");
        assert_eq!(
            relocate(&tree.database, tree.root, tree.b).await.unwrap_err().code(),
            "org_root_immutable"
        );
        assert_eq!(
            relocate(&tree.database, org(), tree.b).await.unwrap_err().code(),
            "org_not_found"
        );
        assert_eq!(add(&tree.database, org(), org()).await.unwrap_err().code(), "org_not_found");
        // Dời hợp lệ: A (kèm A1) xuống dưới B.
        relocate(&tree.database, tree.a, tree.b).await.unwrap();
        let lineage = OrgTree::ancestors(
            &autoxide_testkit::all_tenants(&tree.database).read(),
            DEFAULT_TENANT,
            tree.a1,
        )
        .await
        .unwrap();
        assert_eq!(lineage, vec![tree.a1, tree.a, tree.b, tree.root]);
        assert!(
            OrgTree::is_within(
                &autoxide_testkit::all_tenants(&tree.database).read(),
                DEFAULT_TENANT,
                tree.a1,
                &[tree.b]
            )
            .await
            .unwrap()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn vuot_do_sau_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        // Chuỗi dưới A1 (độ sâu 2) tới độ sâu tối đa.
        let mut parent = tree.a1;
        for _ in 3..=MAX_DEPTH {
            let next = org();
            add(&tree.database, next, parent).await.unwrap();
            parent = next;
        }
        let error = add(&tree.database, org(), parent).await.unwrap_err();
        assert_eq!(error.code(), "org_depth_exceeded");
        assert!(error.message().contains('8'), "{}", error.message());
        // Dời B (một nút) xuống đáy chuỗi: độ sâu 9, quá. Dời A (nhánh cao 7) xuống dưới B: đáy ở
        // độ sâu 2 + 7 = 9, quá. Dời A1 (nhánh cao 6) xuống dưới B: đáy ở 2 + 6 = 8, vừa.
        for (id, parent) in [(tree.b, parent), (tree.a, tree.b)] {
            assert_eq!(
                relocate(&tree.database, id, parent).await.unwrap_err().code(),
                "org_depth_exceeded"
            );
        }
        relocate(&tree.database, tree.a1, tree.b).await.unwrap();
        let deepest = OrgTree::ancestors(
            &autoxide_testkit::all_tenants(&tree.database).read(),
            DEFAULT_TENANT,
            parent,
        )
        .await
        .unwrap();
        assert_eq!(deepest.len(), usize::from(MAX_DEPTH) + 1);
        let leaf = org();
        assert_eq!(
            add(&tree.database, leaf, parent).await.unwrap_err().code(),
            "org_depth_exceeded"
        );
    })
    .await
    .unwrap();
}

/// Bộ sinh số giả ngẫu nhiên đơn giản (LCG) — đủ để trộn thứ tự dời, lặp lại được.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: usize) -> usize {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % below
    }
}

#[tokio::test]
async fn doi_nhanh_cap_nhat_bang_to_tien() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        let mut parents: HashMap<OrgId, OrgId> =
            HashMap::from([(tree.a, tree.root), (tree.b, tree.root), (tree.a1, tree.a)]);
        let mut nodes = vec![tree.a, tree.b, tree.a1];
        let mut random = Lcg(34);
        for _ in 0..12 {
            let id = org();
            let parent = nodes[random.next(nodes.len())];
            if add(&tree.database, id, parent).await.is_ok() {
                parents.insert(id, parent);
                nodes.push(id);
            }
        }
        let chain = |parents: &HashMap<OrgId, OrgId>, mut id: OrgId| {
            let mut lineage = vec![id];
            while let Some(parent) = parents.get(&id) {
                lineage.push(*parent);
                id = *parent;
            }
            lineage
        };
        let (mut moved, mut refused) = (0, 0);
        for _ in 0..200 {
            let id = nodes[random.next(nodes.len())];
            let target =
                if random.next(5) == 0 { tree.root } else { nodes[random.next(nodes.len())] };
            match relocate(&tree.database, id, target).await {
                Ok(()) => {
                    moved += 1;
                    parents.insert(id, target);
                }
                Err(error) => {
                    refused += 1;
                    assert!(
                        ["org_cycle", "org_depth_exceeded"].contains(&error.code()),
                        "{}",
                        error.code()
                    );
                    let would_cycle = chain(&parents, target).contains(&id);
                    assert_eq!(would_cycle, error.code() == "org_cycle");
                }
            }
        }
        assert!(moved > 50 && refused > 0, "moved {moved}, refused {refused}");
        // Bảng tổ tiên khớp với cây tính lại từ `parent_id`, từng nút.
        for id in nodes.iter().copied().chain([tree.root]) {
            let stored = OrgTree::ancestors(
                &autoxide_testkit::all_tenants(&tree.database).read(),
                DEFAULT_TENANT,
                id,
            )
            .await
            .unwrap();
            assert_eq!(stored, chain(&parents, id), "tổ tiên của {id:?}");
            assert!(stored.len() <= usize::from(MAX_DEPTH) + 1);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_nut_cheo_nhau_dong_thoi_khong_tao_vong() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        for _ in 0..4 {
            let (x, y) = (org(), org());
            add(&tree.database, x, tree.root).await.unwrap();
            add(&tree.database, y, tree.root).await.unwrap();
            let (first, second) =
                tokio::join!(relocate(&tree.database, x, y), relocate(&tree.database, y, x));
            let codes: Vec<&str> = [&first, &second]
                .iter()
                .filter_map(|result| result.as_ref().err().map(|error| error.code()))
                .collect();
            assert_eq!(codes, ["org_cycle"], "đúng một bên thành công: {first:?} {second:?}");
            let lx = OrgTree::ancestors(
                &autoxide_testkit::all_tenants(&tree.database).read(),
                DEFAULT_TENANT,
                x,
            )
            .await
            .unwrap();
            let ly = OrgTree::ancestors(
                &autoxide_testkit::all_tenants(&tree.database).read(),
                DEFAULT_TENANT,
                y,
            )
            .await
            .unwrap();
            assert_eq!(lx.last(), Some(&tree.root));
            assert_eq!(ly.last(), Some(&tree.root));
            assert!(lx.len() == 3 || ly.len() == 3, "một nút nằm dưới nút kia: {lx:?} {ly:?}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_nut_va_ghi_du_lieu_dong_thoi() {
    TestDatabase::run(async |test| {
        let (_app, tree) = tree(test).await;
        create_records(&tree.database).await;
        let database = Arc::new(tree.database.clone());
        let locked = Arc::new(AtomicBool::new(false));
        let late_writes = Arc::new(AtomicUsize::new(0));
        let admin = Principal::with_all_permissions(Uuid::now_v7());
        let mut writers = Vec::new();
        for writer in 0..8 {
            let (database, locked, late_writes, admin) =
                (database.clone(), locked.clone(), late_writes.clone(), admin.clone());
            let target = OrgTarget::unowned(tree.a1);
            writers.push(tokio::spawn(async move {
                for attempt in 0..40 {
                    // Lần ghi bắt đầu SAU khi lệnh khoá đã commit thì phải bị từ chối.
                    let after_lock = locked.load(Ordering::SeqCst);
                    let Ok(transaction) =
                        autoxide_testkit::all_tenants(&database).begin_write().await
                    else {
                        continue;
                    };
                    let allowed = admin.require_write_at(&transaction, &READ, target).await;
                    match allowed {
                        Ok(()) => {
                            insert_record_in(
                                &transaction,
                                target.org,
                                admin.user_id(),
                                &format!("{writer}-{attempt}"),
                            )
                            .await;
                            if transaction.commit().await.is_ok() && after_lock {
                                late_writes.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        Err(error) => {
                            assert_eq!(error.code(), "org_frozen");
                            transaction.rollback().await.unwrap();
                        }
                    }
                }
            }));
        }
        tokio::task::yield_now().await;
        let transaction = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        OrgTree::set_writable(&transaction, DEFAULT_TENANT, tree.a, false).await.unwrap();
        transaction.commit().await.unwrap();
        locked.store(true, Ordering::SeqCst);
        for writer in writers {
            writer.await.unwrap();
        }
        assert_eq!(
            late_writes.load(Ordering::SeqCst),
            0,
            "không lệnh ghi nào bắt đầu sau khi khoá mà thành công"
        );
        let transaction = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let error = admin
            .require_write_at(&transaction, &READ, OrgTarget::unowned(tree.a1))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "org_frozen");
        transaction.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

/// Trang nút theo id (keyset) đi hết cây không trùng không sót; tổ tiên của một lô nút gồm chính nút; khách chưa
/// dựng cây có đúng một nút là gốc.
#[tokio::test]
async fn trang_nut_va_to_tien_theo_lo() {
    TestDatabase::run(async |test| {
        let (app, tree) = tree(test).await;
        let tenant = default_tenant(&tree.database);
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let query = autoxide_kernel::pagination::NaturalOrderPageQuery::new(
                Some("3".into()),
                cursor,
                None,
            );
            let page = autoxide_kernel::pagination::PageRequest::try_from(query).unwrap();
            let found = OrgTree::units_page(&tenant, &page).await.unwrap();
            assert!(found.data.len() <= 3);
            seen.extend(found.data);
            cursor = found.pagination.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        let mut all = vec![tree.root, tree.a, tree.b, tree.a1];
        all.sort_by_key(|id| id.as_uuid());
        assert_eq!(seen, all, "theo id, mỗi nút một lần");

        let read = autoxide_testkit::all_tenants(&tree.database).read();
        let stranger = org();
        let pairs = OrgTree::ancestors_of(&read, DEFAULT_TENANT, &[tree.a1, tree.b, stranger])
            .await
            .unwrap();
        let uuids = |pairs: Vec<(OrgId, OrgId)>| -> BTreeSet<(Uuid, Uuid)> {
            pairs.into_iter().map(|(below, above)| (below.as_uuid(), above.as_uuid())).collect()
        };
        let expected = uuids(vec![
            (tree.a1, tree.a1),
            (tree.a1, tree.a),
            (tree.a1, tree.root),
            (tree.b, tree.b),
            (tree.b, tree.root),
        ]);
        assert_eq!(uuids(pairs), expected, "nút lạ không có tổ tiên");
        // Hơn một lô (500 nút một câu): vẫn đủ, không vượt trần tham số.
        let many: Vec<OrgId> = std::iter::repeat_with(org).take(1_200).chain([tree.a1]).collect();
        assert_eq!(OrgTree::ancestors_of(&read, DEFAULT_TENANT, &many).await.unwrap().len(), 3);

        // Khách chưa dựng cây: một nút, là gốc.
        let other = autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7());
        let bare = TenantContext::new(
            other,
            "bare".to_owned(),
            "Bare".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            app.database().clone(),
        );
        let first = autoxide_kernel::pagination::PageRequest::try_from(
            autoxide_kernel::pagination::NaturalOrderPageQuery::default(),
        )
        .unwrap();
        let only = OrgTree::units_page(&bare, &first).await.unwrap();
        assert_eq!(only.data, [root_of(other)]);
        assert_eq!(only.pagination.next_cursor, None);
    })
    .await
    .unwrap();
}
