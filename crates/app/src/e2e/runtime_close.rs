//! Bỏ chương trình (`Runtime`, `TestApp`) giải phóng sổ khách cùng mọi pool: không còn vòng tham chiếu
//! giữa service của module và các sổ chung của kernel giữ chúng sống tới hết tiến trình. Đo bằng `RegistryWatch`
//! (tay cầm `Weak` của sổ khách) trên cả hai database; trên Postgres còn đếm kết nối tới database của app trong
//! `pg_stat_activity`.

use std::time::Duration;

use autoxide_host::tenancy::RegistryWatch;
use autoxide_kernel::database::{Database, statement};
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::{ConnectionTrait as _, DbBackend};

use crate::e2e::serve::start;

/// Chờ tới khi không còn ai giữ sổ khách. Task ghi nhật ký request kết thúc bất đồng bộ (khi bản sao cuối của
/// hàng đợi bị bỏ), nên không đòi giải phóng ngay tức khắc — nhưng có hạn: vòng tham chiếu thì không bao giờ về 0.
async fn released(watch: &RegistryWatch) -> bool {
    for _ in 0..250 {
        if !watch.is_alive() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn bo_runtime_giai_phong_so_khach() {
    TestDatabase::run(async |test| {
        let files = std::env::temp_dir().join(format!("autoxide-close-{}", uuid::Uuid::now_v7()));
        let runtime =
            start(test.url(), &[("AUTOXIDE_FILES_DIR", files.display().to_string())]).await;
        let watch = autoxide_host::tenancy::watch(&runtime.modules.tenancy().unwrap());
        let database = runtime.database.clone();
        drop(runtime);
        assert!(released(&watch).await, "something still holds the tenant registry");
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(&files);
    })
    .await
    .unwrap();
}

/// Số kết nối của client tới database tên `name`, đọc qua `observer` (Postgres).
async fn connections_to(observer: &Database, name: &str) -> i64 {
    let sql = "SELECT COUNT(*) AS n FROM pg_stat_activity \
               WHERE datname = $1 AND backend_type = 'client backend'";
    let row = observer
        .read()
        .query_one_raw(statement(DbBackend::Postgres, sql, [name.into()]))
        .await
        .unwrap()
        .unwrap();
    row.try_get("", "n").unwrap()
}

/// `TestApp` đủ module, nhiều khách: bỏ app thì sổ khách được giải phóng, và (Postgres) mọi kết nối của app đóng —
/// không cần ai gọi `close`.
#[tokio::test]
async fn bo_test_app_tra_ket_noi() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-close-{}", uuid::Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .tenant("shop");
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let watch = autoxide_host::tenancy::watch(app.registry());
        // Đếm từ một database khác: kết nối của người đếm không lẫn vào số đếm.
        let observed = if test.backend() == autoxide_kernel::config::DatabaseBackend::Postgres {
            let sql = "SELECT current_database()::text AS name";
            let row = app
                .database()
                .read()
                .query_one_raw(statement(DbBackend::Postgres, sql, []))
                .await
                .unwrap()
                .unwrap();
            let name: String = row.try_get("", "name").unwrap();
            let url = test.extra_database().await.unwrap();
            let source = ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
            let config = crate::settings::read(&source).unwrap().config.database;
            let observer = Database::connect(&config).await.unwrap();
            assert!(connections_to(&observer, &name).await > 0, "the pools of the app are open");
            Some((observer, name))
        } else {
            None
        };
        drop(app);
        assert!(released(&watch).await, "something still holds the tenant registry");
        if let Some((observer, name)) = observed {
            // Pool bị bỏ đóng kết nối của nó ở nền: chờ có hạn.
            let mut open = connections_to(&observer, &name).await;
            for _ in 0..250 {
                if open == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                open = connections_to(&observer, &name).await;
            }
            assert_eq!(open, 0, "connections of the app are left open");
            observer.close().await.unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
