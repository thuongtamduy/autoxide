//! Diễn tập khôi phục sau sự cố ở chế độ nhiều khách (bước 71 G13 "Mục tiêu khôi phục sau sự cố"), trên database gate đang chọn: khách `a` ở database riêng (placement `a`) có kho
//! file riêng, khách `b` ở database chung. `autoxide backup --all`; rồi sự cố — database của `a` trống lại ở đúng địa
//! chỉ và thư mục file riêng của nó mất hẳn; `autoxide restore --placement a`; rồi đọc lại qua REST: file của `a` khớp
//! từng byte, `b` không bị chạm suốt thời gian đó. Diễn tập cho database chính có ở `restore_drill.rs`.

use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_kernel::unstable::storage::StorageLocation;
use autoxide_kernel::unstable::tenancy::PlacementId;
use autoxide_testkit::{TestApp, TestDatabase};

use crate::commands::backup::run_backup;
use crate::commands::backup_placements::restore_placement;

const SECRET: &str = "a-configured-secret-that-is-long-enough-0123";
const FILE_PERMISSIONS: [&str; 2] = ["files.upload", "files.manage"];

/// Database mất sạch: mọi bảng bị xoá, database trống ở đúng địa chỉ cũ (như dựng lại máy chủ database).
async fn lose(database: &autoxide_kernel::database::Database) {
    use sea_orm::ConnectionTrait as _;
    let write = database.write();
    let backend = write.get_database_backend();
    let (list, drop, before) = match backend {
        sea_orm::DbBackend::Postgres => (
            "SELECT tablename AS name FROM pg_tables WHERE schemaname = current_schema()",
            "DROP TABLE IF EXISTS \"{}\" CASCADE",
            None,
        ),
        _ => (
            // Bảng phụ của FTS5 đi theo bảng ảo của nó: xoá bảng ảo là đủ.
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             AND name NOT IN (SELECT name FROM pragma_table_list WHERE type = 'shadow')",
            "DROP TABLE IF EXISTS \"{}\"",
            Some("PRAGMA foreign_keys = OFF"),
        ),
    };
    if let Some(sql) = before {
        write.execute_raw(autoxide_kernel::database::statement(backend, sql, [])).await.unwrap();
    }
    let rows =
        write.query_all_raw(autoxide_kernel::database::statement(backend, list, [])).await.unwrap();
    for row in rows {
        let name: String = row.try_get("", "name").unwrap();
        let sql = drop.replace("{}", &name);
        write.execute_raw(autoxide_kernel::database::statement(backend, sql, [])).await.unwrap();
    }
    if before.is_some() {
        let sql = "PRAGMA foreign_keys = ON";
        write.execute_raw(autoxide_kernel::database::statement(backend, sql, [])).await.unwrap();
    }
}

#[tokio::test]
async fn dien_tap_khoi_phuc_khach_co_database_va_kho_file_rieng() {
    TestDatabase::run(async |test| {
        let root = std::env::temp_dir().join(format!("autoxide-drill-{}", uuid::Uuid::now_v7()));
        let (shared, own, mail) = (root.join("files"), root.join("a-files"), root.join("mail"));
        let (shared_text, mail_text) = (shared.display().to_string(), mail.display().to_string());
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &shared_text)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &mail_text)
            .setting("AUTOXIDE_SECRET_KEY", SECRET)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .tenant_dedicated("a")
            .tenant("b")
            .user_in("a", "token-a", 2, &FILE_PERMISSIONS)
            .user_in("b", "token-b", 3, &FILE_PERMISSIONS);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let placements = autoxide_host::tenancy::placements(app.modules(), app.registry()).unwrap();
        let location = StorageLocation::Local { dir: own.display().to_string() };
        // `force`: khách `a` chưa có file nào, kho mới không phải giữ gì.
        placements.set_storage("a", Some(location), true).await.unwrap();

        // 1. Dữ liệu thật qua REST: mỗi khách một file.
        let upload = async |token: &str, text: &'static str| {
            let answer = app
                .post("/api/v1/files?name=hello.txt")
                .token(token)
                .header("content-type", "text/plain")
                .bytes(text)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), 201, "{}", answer.json());
            answer.json()["data"]["id"].as_str().unwrap().to_owned()
        };
        let file_a = upload("token-a", "the data of tenant a").await;
        let file_b = upload("token-b", "the data of tenant b").await;
        let content = async |token: &str, file: &str| {
            let answer = app
                .get(&format!("/api/v1/files/{file}/content"))
                .token(token)
                .send()
                .await
                .unwrap();
            (answer.status_code().as_u16(), answer.body().to_vec())
        };

        // 2. `autoxide backup --all`: database chính, rồi database và kho file riêng của placement `a`.
        let settings = || {
            let source = ConfigSource::from_pairs([
                ("DATABASE_URL", test.url()),
                ("AUTOXIDE_FILES_DIR", shared_text.as_str()),
                ("AUTOXIDE_MAIL_FILE_DIR", mail_text.as_str()),
                ("AUTOXIDE_TENANCY_MODE", "multi"),
                ("AUTOXIDE_SECRET_KEY", SECRET),
                ("AUTOXIDE_MODULES", "all"),
            ]);
            crate::settings::read(&source).unwrap()
        };
        let backup = root.join("backup");
        let report = run_backup(settings(), backup.clone(), true).await.unwrap();
        assert!(report.contains("Backed up placement a: "), "{report}");
        assert!(report.contains(" and 1 files"), "{report}");

        // 3. Sự cố: database của `a` trống lại ở đúng địa chỉ, thư mục file riêng của nó mất hẳn.
        let id = placements.list().await.unwrap().into_iter().find(|p| p.name == "a").unwrap().id;
        let database = app.registry().placement_database(PlacementId::from_uuid(id)).await.unwrap();
        lose(&database).await;
        std::fs::remove_dir_all(&own).unwrap();
        // Khách ở database chung vẫn phục vụ bình thường.
        assert_eq!(content("token-b", &file_b).await, (200, b"the data of tenant b".to_vec()));

        // 4. `autoxide restore --placement a` rồi đọc lại qua REST.
        let report = restore_placement(settings(), backup.clone(), "a".to_owned()).await.unwrap();
        assert!(report.contains("Restored placement a:"), "{report}");
        let a = app.tenant("a").await.unwrap().id();
        app.registry().invalidate(a);
        assert_eq!(content("token-a", &file_a).await, (200, b"the data of tenant a".to_vec()));
        assert_eq!(content("token-b", &file_b).await, (200, b"the data of tenant b".to_vec()));
        // File của `a` về đúng kho riêng của nó (thư mục đã mất được dựng lại), không vào kho chung.
        assert!(own.exists(), "the files of `a` are back in its own storage");
        let _ = std::fs::remove_dir_all(&root);
    })
    .await
    .unwrap();
}
