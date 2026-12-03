//! `OrgTree::subtree` (lớp `db`): lọc dòng theo nhánh của cây tổ chức bằng câu con trên bảng closure của kernel, cả
//! SQLite và Postgres; điều kiện mang khách của nó — query của handle khách khác bị từ chối.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use autoxide_kernel::db::{
    Queries as _, Record, TenantKey, all_tenants_for_tests, register_tenant_tables_for_tests,
};
use autoxide_kernel::tenancy::{
    DEFAULT_TENANT, MAIN_PLACEMENT, OrgId, OrgTree, TenantContext, TenantId, TenantStatus,
};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_branch_row", scope = tenant)]
struct BranchRow {
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    name: String,
}

#[tokio::test]
async fn loc_theo_nhanh_va_tu_choi_handle_khach_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let database = app.database().clone();
        register_tenant_tables_for_tests(&["kernel_t_branch_row"]);
        let tx = all_tenants_for_tests(&database).begin_write().await.unwrap();
        tx.sql(
            "CREATE TABLE kernel_t_branch_row (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
             org_id uuid NOT NULL, name varchar(20) NOT NULL)",
        )
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        // Cây: gốc → A, B; A1 dưới A.
        let (a, b, a1) = (
            OrgId::from_uuid(Uuid::now_v7()),
            OrgId::from_uuid(Uuid::now_v7()),
            OrgId::from_uuid(Uuid::now_v7()),
        );
        let write = database.begin_write().await.unwrap();
        let root =
            OrgTree::insert_root(&autoxide_kernel::db::executor_for_tests(&write), DEFAULT_TENANT)
                .await
                .unwrap();
        OrgTree::insert(
            &autoxide_kernel::db::executor_for_tests(&write),
            DEFAULT_TENANT,
            a,
            root,
            8,
        )
        .await
        .unwrap();
        OrgTree::insert(
            &autoxide_kernel::db::executor_for_tests(&write),
            DEFAULT_TENANT,
            b,
            root,
            8,
        )
        .await
        .unwrap();
        OrgTree::insert(&autoxide_kernel::db::executor_for_tests(&write), DEFAULT_TENANT, a1, a, 8)
            .await
            .unwrap();
        write.commit().await.unwrap();
        let tenant = app.default_tenant();
        let tx = tenant.db().begin_write().await.unwrap();
        for (org, name) in [(root, "root"), (a, "a"), (b, "b"), (a1, "a1")] {
            let row = BranchRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org.as_uuid(),
                name: name.to_owned(),
            };
            tx.insert(row).exec().await.unwrap();
        }
        tx.commit().await.unwrap();

        let names = |rows: Vec<BranchRow>| -> BTreeSet<String> {
            rows.into_iter().map(|row| row.name).collect()
        };
        let read = tenant.db();
        let branch_a = read
            .read()
            .find::<BranchRow>()
            .filter(OrgTree::subtree(&tenant, &[a], BranchRow::ORG_ID))
            .all()
            .await
            .unwrap();
        assert_eq!(names(branch_a), BTreeSet::from(["a".to_owned(), "a1".to_owned()]));
        let two = read
            .read()
            .find::<BranchRow>()
            .filter(OrgTree::subtree(&tenant, &[a1, b], BranchRow::ORG_ID))
            .all()
            .await
            .unwrap();
        assert_eq!(names(two), BTreeSet::from(["a1".to_owned(), "b".to_owned()]));
        let whole = read
            .read()
            .find::<BranchRow>()
            .filter(OrgTree::subtree(&tenant, &[root], BranchRow::ORG_ID))
            .count()
            .await
            .unwrap();
        assert_eq!(whole, 4);

        // Điều kiện của khách mặc định trên handle của khách khác: bị từ chối, không lặng lẽ trả rỗng.
        let other = TenantContext::new(
            TenantId::from_uuid(Uuid::from_u128(0xB0B)),
            "other".to_owned(),
            "Other".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let refused = other
            .db()
            .read()
            .find::<BranchRow>()
            .filter(OrgTree::subtree(&tenant, &[a], BranchRow::ORG_ID))
            .all()
            .await;
        assert!(refused.is_err());
    })
    .await
    .unwrap();
}
