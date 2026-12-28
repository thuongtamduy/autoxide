//! `autoxide doctor` trên bản cài nhiều khách: các bước kiểm của module thấy mọi khách trên mọi database, như lúc chạy thật.

use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{TenantAdmin, TenantChanges};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const KEY: &str = "a-configured-secret-that-is-long-enough-0123";

async fn settle(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    let worker = app.modules().worker(2).unwrap();
    while dispatcher.run_once().await.unwrap() + worker.run_once().await.unwrap() > 0 {}
}

/// Khách đã xoá hẳn: phần nhật ký giữ lại đã bỏ dữ liệu, không phải bị sửa. Nhật ký bị sửa ở database của một placement thì được báo.
#[tokio::test]
async fn doctor_thay_moi_khach_tren_moi_database() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-doctor-{}", Uuid::now_v7()));
        let files = dir.join("files").display().to_string();
        let mail = dir.join("mail").display().to_string();
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", KEY)
            .setting("AUTOXIDE_FILES_DIR", &files)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &mail)
            .tenant("closing")
            .tenant_dedicated("apart");
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        settle(&app).await;
        let failed_on = async |jobs_of: &str| {
            let source = ConfigSource::from_pairs([
                ("AUTOXIDE_WORKER_PLACEMENTS", jobs_of),
                ("DATABASE_URL", test.url()),
                ("AUTOXIDE_TENANCY_MODE", "multi"),
                ("AUTOXIDE_SECRET_KEY", KEY),
                ("AUTOXIDE_FILES_DIR", files.as_str()),
                ("AUTOXIDE_MAIL_FILE_DIR", mail.as_str()),
            ]);
            let settings = crate::settings::read(&source).unwrap().for_command();
            crate::commands::doctor::failed_checks(settings).await
        };
        let failed = async || failed_on("all").await;
        assert_eq!(failed().await, []);

        let admin = app.api::<TenantAdmin>().unwrap();
        let mut change = TenantChanges::default();
        change.status = Some("suspended".to_owned());
        let closing = app.tenant("closing").await.unwrap().id().as_uuid();
        admin.update(Actor::system(), closing, change, None).await.unwrap();
        admin.erase(Actor::system(), "closing", "The company closed.").await.unwrap();
        settle(&app).await;
        assert_eq!(failed().await, []);

        let apart = app.tenant("apart").await.unwrap();
        // Sửa thẳng một dòng, như người có quyền ghi database.
        let write = autoxide_testkit::all_tenants(apart.database()).begin_write().await.unwrap();
        let changed = write
            .sql("UPDATE audit_entry SET action = 'auth.forged' WHERE tenant_id = :owner AND sequence = 1")
            .bind("owner", apart.id().as_uuid())
            .execute()
            .await
            .unwrap();
        assert_eq!(changed, 1);
        write.commit().await.unwrap();
        let found = failed().await;
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "audit.chain");
        assert!(found[0].1.contains("placement `apart`"), "{found:?}");
        // Máy chỉ chạy job của vài placement: `doctor` chạy ở đó vẫn kiểm mọi placement.
        assert_eq!(failed_on("main").await, found);
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}
