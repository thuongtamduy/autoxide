//! `tenant_directory` / `TestApp::tenant_directory`: cửa sang khách khác của một module dựng từ manifest của nó, chỉ
//! nhận lý do manifest khai — như lúc chạy thật. Kèm `AllTenants::write_with_retry` trên database thật. Chạy trên cả
//! SQLite và Postgres.

#![cfg(feature = "unstable")]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_testkit::{TestApp, TestDatabase};

const DECLARED: CrossTenant = CrossTenant::new("notes.sweep", "Sweep old notes of every tenant.");
const FORGOTTEN: CrossTenant = CrossTenant::new("notes.forgotten", "Not in the manifest.");

fn manifest() -> Manifest {
    Manifest::new("notes", "").cross_tenant([DECLARED])
}

#[tokio::test]
async fn so_test_chi_nhan_ly_do_manifest_khai() {
    TestDatabase::run(async |test| {
        let database = test.connect().await.unwrap();
        let directory = autoxide_testkit::tenant_directory(&database, &manifest());
        assert!(directory.platform_tenant(&DECLARED).unwrap().is_platform());
        assert!(directory.platform_tenant(&FORGOTTEN).is_err());
        let (tenant, raw) =
            directory.resolve_link_token(&DECLARED, None, "raw").await.unwrap().unwrap();
        assert!(tenant.is_platform());
        assert_eq!(raw, "raw");
        assert!(directory.resolve_link_token(&FORGOTTEN, None, "raw").await.is_err());

        let all = autoxide_testkit::all_tenants(&database);
        let answer = all
            .write_with_retry(move || async move {
                let transaction = all.begin_write().await?;
                transaction.commit().await?;
                Ok::<_, autoxide_kernel::error::Error>(42)
            })
            .await
            .unwrap();
        assert_eq!(answer, 42);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_test_cua_app_dung_so_cua_app() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let directory = app.tenant_directory(&manifest());
        assert_eq!(directory.platform_tenant(&DECLARED).unwrap().id(), app.default_tenant().id());
        assert!(directory.platform_tenant(&FORGOTTEN).is_err());
    })
    .await
    .unwrap();
}
