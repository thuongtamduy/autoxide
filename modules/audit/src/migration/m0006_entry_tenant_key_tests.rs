//! Test của `m0006_entry_tenant_key`: lên / lùi giữ dữ liệu, lùi từ chối khi hai khách giữ cùng `id`.

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use uuid::Uuid;

/// Dòng (khách, id, action) của bảng, theo khách rồi id.
async fn entries(app: &TestApp) -> Vec<(Uuid, Uuid, String)> {
    // tenant-scope: test đọc mọi dòng của bảng để so trước / sau migration.
    all_tenants(app.database())
        .read_latest()
        .sql("SELECT tenant_id, id, action FROM audit_entry ORDER BY tenant_id, id")
        .all()
        .await
        .unwrap()
}

/// Lùi rồi lên lại giữ nguyên mọi dòng; sau khi lên, hai khách giữ được cùng `id`; khi đó lùi bị từ chối, không đổi gì.
#[tokio::test]
async fn doi_khoa_chinh_giu_du_lieu_va_lui_tu_choi_id_trung() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let shared = Uuid::now_v7();
        let insert = async |tenant: Uuid, id: Uuid| {
            let write = all_tenants(app.database()).begin_write().await.unwrap();
            // tenant-scope: test ghi dòng của một khách nêu rõ ở câu.
            write
                .sql(
                    "INSERT INTO audit_entry (tenant_id, id, module, action, occurred_at, recorded_at, org_id) \
                     VALUES (:t, :id, 'test', 'test.done', :at, :at, :t)",
                )
                .bind("t", tenant)
                .bind("id", id)
                .bind("at", autoxide_kernel::time::Timestamp::now())
                .execute()
                .await
                .unwrap();
            write.commit().await.unwrap();
        };
        insert(a.id().as_uuid(), shared).await;
        insert(a.id().as_uuid(), Uuid::now_v7()).await;
        let before = entries(&app).await;
        let migrator = app.modules().migrator().unwrap();
        // Ba bước: `m0007_forgotten_key_index` và bản nâng cấp dữ liệu `u0003_unkeyed_hashes` (chạy sau `m0006`) lùi
        // trước.
        migrator.down(app.database(), "audit", 3).await.unwrap();
        assert_eq!(entries(&app).await, before);
        migrator.up(app.database()).await.unwrap();
        assert_eq!(entries(&app).await, before);

        insert(b.id().as_uuid(), shared).await;
        let both = entries(&app).await;
        let refused = migrator.down(app.database(), "audit", 3).await.unwrap_err();
        assert!(refused.to_string().contains("kept by two tenants"), "{refused}");
        assert_eq!(entries(&app).await, both);
    })
    .await
    .unwrap();
}
