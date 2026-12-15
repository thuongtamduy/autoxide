//! Khách CHƯA dựng cây tổ chức (bảng closure chưa có cả dòng của gốc): grant `subtree` ở gốc phủ chính gốc — như
//! `unit` / `own` / `tenant` ở gốc, và như sau khi dựng cây. Không rộng hơn: nút bịa, gốc của khách khác, `subtree` ở
//! một nút không phải gốc vẫn bị từ chối; danh sách (điều kiện SQL) khớp kiểm từng bản ghi. Rào nút của API key ở
//! gốc cũng vậy. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use autoxide_kernel::access::ScopedPermission;
use autoxide_kernel::access::{Decision, Grant, OrgTarget, Permission, Principal, Scope};
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId, root_of};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::{TestApp, TestDatabase, register_tenant_tables};
use uuid::Uuid;

const READ: Permission = ScopedPermission::new("demo.read", "Read records.").permission();

// Bảng tên `kernel_…` vì crate đang biên dịch là `autoxide-kernel` (derive kiểm tiền tố).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_bare_record", scope = tenant)]
struct Bare {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    owner_id: Option<Uuid>,
}

fn holding(user: Uuid, org: OrgId, scope: Scope) -> Principal {
    Principal::with_grants(user, [(READ.name().to_owned(), Grant::new(org, scope))])
}

#[tokio::test]
async fn subtree_o_goc_phu_goc_khi_chua_dung_cay() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let database = app.database().clone();
        let tenant = TenantContext::new(
            DEFAULT_TENANT,
            "default".to_owned(),
            "Default".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let root = root_of(DEFAULT_TENANT);
        let other_root = root_of(TenantId::from_uuid(Uuid::now_v7()));
        let bogus = OrgId::from_uuid(Uuid::now_v7());
        let user = Uuid::now_v7();

        register_tenant_tables(&["kernel_t_bare_record"]);
        let all = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        all.sql(
            "CREATE TABLE kernel_t_bare_record (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
             org_id uuid NOT NULL, owner_id uuid)",
        )
        .execute()
        .await
        .unwrap();
        all.commit().await.unwrap();
        // Bản ghi ở gốc (có chủ / không chủ), ở nút bịa, ở gốc của khách khác (ghi nhầm khách).
        let mut records = Vec::new();
        for (org, owner) in
            [(root, Some(user)), (root, None), (bogus, Some(user)), (other_root, Some(user))]
        {
            let id = Uuid::now_v7();
            let row = Bare {
                id,
                tenant_id: TenantKey::new(DEFAULT_TENANT),
                org_id: org.as_uuid(),
                owner_id: owner,
            };
            let write = tenant.db().begin_write().await.unwrap();
            write.insert(row).exec().await.unwrap();
            write.commit().await.unwrap();
            records.push((id, org, owner));
        }
        let at_root: BTreeSet<Uuid> =
            records.iter().filter(|(_, org, _)| *org == root).map(|(id, _, _)| *id).collect();

        let read = autoxide_testkit::all_tenants(&database).read();
        // Danh sách theo điều kiện SQL và kiểm từng bản ghi: phải bằng nhau, và bằng `expected`.
        let both = async |principal: &Principal, expected: &BTreeSet<Uuid>, label: &str| {
            let condition = principal
                .scope(&READ, Bare::ORG_ID, None::<autoxide_kernel::db::Col<Bare, Uuid>>)
                .unwrap();
            let listed: BTreeSet<Uuid> = tenant
                .db()
                .read()
                .find::<Bare>()
                .filter(condition)
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|row| row.id)
                .collect();
            let mut each = BTreeSet::new();
            for (id, org, _) in &records {
                let decision =
                    principal.check(&read, &READ, OrgTarget::unowned(*org)).await.unwrap();
                if decision == Decision::Allow {
                    each.insert(*id);
                }
            }
            assert_eq!(&listed, expected, "{label}: danh sách");
            assert_eq!(&each, expected, "{label}: kiểm từng bản ghi");
        };

        // Ở gốc, mọi độ sâu theo nút đều phủ đúng các bản ghi ở gốc — `subtree` không còn là ngoại lệ.
        for scope in [Scope::Subtree, Scope::Unit, Scope::Own] {
            let principal = holding(user, root, scope);
            both(&principal, &at_root, &format!("{scope:?} ở gốc")).await;
            assert!(principal.reaches(&read, root).await.unwrap(), "{scope:?}: làm việc ở gốc");
            assert!(!principal.reaches(&read, bogus).await.unwrap(), "{scope:?}: nút bịa");
            // Rào nút của API key ở gốc: không cắt gì thêm.
            let fenced = principal.clone().with_fence(root);
            both(&fenced, &at_root, &format!("{scope:?} ở gốc, rào ở gốc")).await;
            assert_eq!(fenced.default_unit(&read, &READ).await.unwrap(), root, "{scope:?}");
        }
        assert!(
            holding(user, root, Scope::Subtree)
                .require_at(&read, &READ, OrgTarget::owned(root, Some(user)))
                .await
                .is_ok()
        );

        // Toàn khách với rào ở gốc: chỉ bản ghi ở gốc (nút bịa, gốc của khách khác ngoài rào).
        let whole = holding(user, root, Scope::Tenant).with_fence(root);
        both(&whole, &at_root, "tenant, rào ở gốc").await;

        // Không mở rộng: `subtree` ở nút bịa hay ở gốc của khách khác không phủ gì, kể cả gốc của khách này.
        for org in [bogus, other_root] {
            let principal = holding(user, org, Scope::Subtree);
            both(&principal, &BTreeSet::new(), "subtree ở nút không phải gốc của khách").await;
            assert!(!principal.reaches(&read, root).await.unwrap());
            assert!(!principal.reaches(&read, org).await.unwrap());
        }
        // Rào ở nút bịa: grant `subtree` ở gốc không thoát được rào.
        let fenced_away = holding(user, root, Scope::Subtree).with_fence(bogus);
        both(&fenced_away, &BTreeSet::new(), "rào ở nút bịa").await;
        // Principal của khách khác: gốc của khách này không phải gốc của nó.
        let elsewhere = holding(user, other_root, Scope::Subtree)
            .in_tenant(TenantId::from_uuid(other_root.as_uuid()));
        assert_eq!(
            elsewhere.check(&read, &READ, OrgTarget::unowned(root)).await.unwrap(),
            Decision::OutOfScope
        );
    })
    .await
    .unwrap();
}
