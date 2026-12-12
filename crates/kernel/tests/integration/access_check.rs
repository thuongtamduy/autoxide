//! Test `loc_danh_sach_khop_kiem_tung_ban_ghi`: sinh ngẫu nhiên cây tổ chức,
//! bản ghi và grant (`own` / `unit` / `subtree` / `tenant`, hàng rào của API key); với mỗi người gọi,
//! tập bản ghi danh sách trả về (điều kiện SQL) phải BẰNG ĐÚNG tập bản ghi mà kiểm từng bản ghi
//! (`Principal::check`) cho qua. Một phần bản ghi không có người sở hữu (`owner_id` NULL): với cột chủ, độ sâu `own`
//! không với tới chúng ở cả hai đường (`OrgTarget::owned`); không xét cột chủ thì `own` như `unit`
//! (`OrgTarget::unowned`). Chạy trên cả SQLite và Postgres.
//!
//! Sinh số bằng SplitMix64 với hạt cố định: lỗi thì in hạt và vòng để chạy lại đúng trường hợp đó.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::collections::BTreeSet;

use autoxide_kernel::access::Decision;
use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::register_tenant_tables;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const MAX_DEPTH: u8 = 8;
const READ: Permission = ScopedPermission::new("demo.read", "Read records.").permission();
const OTHER: Permission = ScopedPermission::new("demo.other", "Something else.").permission();
const SEEDS: [u64; 3] = [7, 2026, 0x5eed];
const ORGS: usize = 10;
const USERS: usize = 3;
const RECORDS: usize = 24;
const ROUNDS: usize = 30;

// Bảng tên `kernel_…` vì crate đang biên dịch là `autoxide-kernel` (derive kiểm tiền tố).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_demo_record", scope = tenant)]
struct Demo {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    owner_id: Option<Uuid>,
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

/// SplitMix64: đủ đều cho test, không cần thêm thư viện.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

struct World {
    orgs: Vec<OrgId>,
    users: Vec<Uuid>,
    /// (id, nút, người sở hữu; `None`: bản ghi không có chủ)
    records: Vec<(Uuid, OrgId, Option<Uuid>)>,
    /// Bản ghi gắn với nút KHÔNG có trong cây (dữ liệu cũ).
    outside: BTreeSet<Uuid>,
}

async fn build(database: &Database, rng: &mut Rng) -> World {
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&transaction, DEFAULT_TENANT).await.unwrap();
    let mut orgs = vec![root];
    let mut depths = vec![1u8];
    for _ in 0..ORGS {
        // Cha ngẫu nhiên trong các nút còn chỗ cho thêm một tầng.
        let open: Vec<usize> = (0..orgs.len()).filter(|&index| depths[index] < MAX_DEPTH).collect();
        let parent = rng.pick(&open);
        let id = OrgId::from_uuid(Uuid::now_v7());
        OrgTree::insert(&transaction, DEFAULT_TENANT, id, orgs[parent], MAX_DEPTH).await.unwrap();
        orgs.push(id);
        depths.push(depths[parent] + 1);
    }
    transaction.commit().await.unwrap();

    register_tenant_tables(&["kernel_t_demo_record"]);
    let all = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    all.sql(
        "CREATE TABLE kernel_t_demo_record (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
         org_id uuid NOT NULL, owner_id uuid)",
    )
    .execute()
    .await
    .unwrap();
    all.commit().await.unwrap();
    let users: Vec<Uuid> = (0..USERS).map(|_| Uuid::now_v7()).collect();
    let mut records = Vec::with_capacity(RECORDS);
    let mut outside = BTreeSet::new();
    for index in 0..RECORDS {
        // Một phần tư số bản ghi ở nút không có trong cây (ID bịa).
        let org = if index % 4 == 3 { OrgId::from_uuid(Uuid::now_v7()) } else { rng.pick(&orgs) };
        // Một phần năm số bản ghi không có chủ.
        let owner = if index % 5 == 1 { None } else { Some(rng.pick(&users)) };
        let id = Uuid::now_v7();
        if !orgs.contains(&org) {
            outside.insert(id);
        }
        let row = Demo {
            id,
            tenant_id: TenantKey::new(DEFAULT_TENANT),
            org_id: org.as_uuid(),
            owner_id: owner,
        };
        let write = default_tenant(database).db().begin_write().await.unwrap();
        write.insert(row).exec().await.unwrap();
        write.commit().await.unwrap();
        records.push((id, org, owner));
    }
    World { orgs, users, records, outside }
}

/// Người gọi ngẫu nhiên: thường là vài grant của `demo.read`; đôi khi admin, đôi khi chỉ có
/// permission khác; đôi khi có hàng rào của API key.
fn principal(world: &World, rng: &mut Rng) -> Principal {
    let user = rng.pick(&world.users);
    let scopes = [Scope::Own, Scope::Unit, Scope::Subtree, Scope::Tenant];
    let principal = match rng.below(10) {
        0 => Principal::with_all_permissions(user),
        1 => Principal::with_grants(
            user,
            [(OTHER.name().to_owned(), Grant::new(rng.pick(&world.orgs), Scope::Subtree))],
        ),
        _ => {
            // `tenant` hiếm hơn để phần lớn vòng thật sự lọc.
            let count = 1 + rng.below(3);
            let grants: Vec<(String, Grant)> = (0..count)
                .map(|_| {
                    let scope =
                        if rng.below(8) == 0 { Scope::Tenant } else { rng.pick(&scopes[..3]) };
                    (READ.name().to_owned(), Grant::new(rng.pick(&world.orgs), scope))
                })
                .collect();
            Principal::with_grants(user, grants)
        }
    };
    if rng.below(4) == 0 { principal.with_fence(rng.pick(&world.orgs)) } else { principal }
}

async fn listed(
    database: &Database,
    principal: &Principal,
    with_owner: bool,
) -> Option<BTreeSet<Uuid>> {
    let owner = with_owner.then_some(Demo::OWNER_ID);
    let condition = match principal.scope(&READ, Demo::ORG_ID, owner) {
        Ok(condition) => condition,
        Err(error) => {
            assert_eq!(error.code(), "permission_denied");
            return None;
        }
    };
    let rows =
        default_tenant(database).db().read().find::<Demo>().filter(condition).all().await.unwrap();
    Some(rows.into_iter().map(|row| row.id).collect())
}

async fn checked(
    database: &Database,
    world: &World,
    principal: &Principal,
    with_owner: bool,
) -> Option<BTreeSet<Uuid>> {
    let mut allowed = BTreeSet::new();
    let mut missing = false;
    for &(id, org, owner) in &world.records {
        let target =
            if with_owner { OrgTarget::owned(org, owner) } else { OrgTarget::unowned(org) };
        match principal
            .check(&autoxide_testkit::all_tenants(database).read(), &READ, target)
            .await
            .unwrap()
        {
            Decision::Allow => {
                allowed.insert(id);
            }
            Decision::Missing => missing = true,
            Decision::OutOfScope => {}
        }
    }
    if missing {
        assert!(allowed.is_empty(), "thiếu permission thì không bản ghi nào qua");
        return None;
    }
    Some(allowed)
}

#[tokio::test]
async fn loc_danh_sach_khop_kiem_tung_ban_ghi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let database = app.database().clone();
        for seed in SEEDS {
            let mut rng = Rng(seed);
            let world = build(&database, &mut rng).await;
            let mut seen_partial = 0;
            for round in 0..ROUNDS {
                let principal = principal(&world, &mut rng);
                for with_owner in [true, false] {
                    // Bản ghi ở nút ngoài cây: kiểm từng bản ghi không bao giờ cho qua; danh sách
                    // vẫn có thể hiện chúng (nợ đã biết, chưa sửa) — so hai bên trên bản ghi trong cây.
                    let list = listed(&database, &principal, with_owner)
                        .await
                        .map(|set| &set - &world.outside);
                    let each = checked(&database, &world, &principal, with_owner).await;
                    if let Some(each) = &each {
                        assert!(
                            each.is_disjoint(&world.outside),
                            "hạt {seed}, vòng {round}: nút ngoài cây được cho qua: {principal:?}"
                        );
                    }
                    assert_eq!(
                        list, each,
                        "hạt {seed}, vòng {round}, cột người sở hữu {with_owner}: {principal:?}"
                    );
                    if list.as_ref().is_some_and(|set| !set.is_empty() && set.len() < RECORDS) {
                        seen_partial += 1;
                    }
                }
            }
            // Test chỉ có giá trị khi phần lớn vòng thật sự lọc (không phải tất cả / không gì).
            assert!(seen_partial >= ROUNDS / 2, "hạt {seed}: chỉ {seen_partial} vòng lọc một phần");
            // Hạt sau dựng bảng mẫu lại từ đầu (cây cũ ở lại, không ảnh hưởng: nút mới khác ID).
            let all = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            all.sql("DROP TABLE kernel_t_demo_record").execute().await.unwrap();
            all.commit().await.unwrap();
        }
    })
    .await
    .unwrap();
}
