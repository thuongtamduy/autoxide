//! Bỏ chương trình (`Runtime`, `TestApp`) giải phóng sổ database cùng mọi pool placement: không còn vòng tham chiếu
//! giữa service của module và các sổ chung của kernel giữ chúng sống tới hết tiến trình. Đo bằng `RegistryWatch`
//! (tay cầm `Weak` của sổ database) trên cả hai database; trên Postgres còn đếm kết nối tới placement trong
//! `pg_stat_activity`.

use std::time::Duration;

use autoxide_host::tenancy::RegistryWatch;
use autoxide_kernel::database::{Database, statement};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::{ConnectionTrait as _, DbBackend};

use crate::e2e::media::start;

/// Chờ tới khi không còn ai giữ sổ database. Task ghi nhật ký request kết thúc bất đồng bộ (khi bản sao cuối của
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
async fn bo_runtime_giai_phong_so_database() {
    TestDatabase::run(async |test| {
        let files = std::env::temp_dir().join(format!("autoxide-close-{}", uuid::Uuid::now_v7()));
        let runtime =
            start(test.url(), &[("AUTOXIDE_FILES_DIR", files.display().to_string())]).await;
        let watch = autoxide_host::tenancy::watch(&runtime.modules.tenancy().unwrap());
        let database = runtime.database.clone();
        drop(runtime);
        assert!(released(&watch).await, "something still holds the database registry");
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(&files);
    })
    .await
    .unwrap();
}

/// Số kết nối của client tới database tên `name`, đọc qua `control` (Postgres).
async fn connections_to(control: &Database, name: &str) -> i64 {
    let sql = "SELECT COUNT(*) AS n FROM pg_stat_activity \
               WHERE datname = $1 AND backend_type = 'client backend'";
    let row = control
        .read()
        .query_one_raw(statement(DbBackend::Postgres, sql, [name.into()]))
        .await
        .unwrap()
        .unwrap();
    row.try_get("", "n").unwrap()
}

/// `TestApp` đủ module, có khách trên placement riêng: bỏ app thì sổ database được giải phóng, và (Postgres) mọi kết
/// nối tới placement đóng — không cần ai gọi `close`.
#[tokio::test]
async fn bo_test_app_tra_ket_noi_placement() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-close-{}", uuid::Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .tenant_dedicated("shop");
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let watch = autoxide_host::tenancy::watch(app.registry());
        let postgres = test.backend() == autoxide_kernel::config::DatabaseBackend::Postgres;
        // Mở pool của placement (đọc một câu trên database của khách) và lấy tên database của nó.
        let placement = {
            let shop = app.tenant("shop").await.unwrap();
            let sql =
                if postgres { "SELECT current_database() AS name" } else { "SELECT 'x' AS name" };
            let row = shop
                .database()
                .read()
                .query_one_raw(statement(
                    if postgres { DbBackend::Postgres } else { DbBackend::Sqlite },
                    sql,
                    [],
                ))
                .await
                .unwrap()
                .unwrap();
            row.try_get::<String>("", "name").unwrap()
        };
        // Bản sao pool của database chính (không giữ sổ database): đọc `pg_stat_activity` sau khi bỏ app.
        let control = app.database().clone();
        if postgres {
            assert!(connections_to(&control, &placement).await > 0, "the placement pool is open");
        }
        drop(app);
        assert!(released(&watch).await, "something still holds the database registry");
        if postgres {
            // Pool bị bỏ đóng kết nối của nó ở nền: chờ có hạn.
            let mut open = connections_to(&control, &placement).await;
            for _ in 0..250 {
                if open == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                open = connections_to(&control, &placement).await;
            }
            assert_eq!(open, 0, "connections to the placement are left open");
        }
        control.close().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
