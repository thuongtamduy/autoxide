//! Diễn tập khôi phục sau sự cố ở chế độ nhiều khách, trên database gate đang chọn: hai khách `a`, `b` ở chung một database,
//! mỗi khách một file. `autoxide backup`; rồi sự cố — database trống lại ở đúng địa chỉ và thư mục file mất hẳn; `autoxide
//! restore`; rồi đọc lại qua REST bằng chính app đang chạy: file của từng khách khớp từng byte, khách này không đọc được
//! file của khách kia. Diễn tập một khách, khôi phục sang database khác có ở `restore_drill.rs`.

use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::{TestApp, TestDatabase};

use crate::commands::backup::{run_backup, run_restore};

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
async fn dien_tap_khoi_phuc_moi_khach_trong_mot_database() {
    TestDatabase::run(async |test| {
        let root = std::env::temp_dir().join(format!("autoxide-drill-{}", uuid::Uuid::now_v7()));
        let (files, mail) = (root.join("files"), root.join("mail"));
        let (files_text, mail_text) = (files.display().to_string(), mail.display().to_string());
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &files_text)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &mail_text)
            .setting("AUTOXIDE_SECRET_KEY", SECRET)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .tenant("a")
            .tenant("b")
            .user_in("a", "token-a", 2, &FILE_PERMISSIONS)
            .user_in("b", "token-b", 3, &FILE_PERMISSIONS);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();

        // 1. Dữ liệu thật qua REST: mỗi khách một file.
        let upload = async |token: &str, text: &'static str| {
            let (status, answer) =
                super::file_upload::upload(&app, token, "hello.txt", "text/plain", text.as_bytes())
                    .await;
            assert_eq!(status, 200, "{answer}");
            answer["data"]["id"].as_str().unwrap().to_owned()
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

        let both_served = async || {
            assert_eq!(content("token-a", &file_a).await, (200, b"the data of tenant a".to_vec()));
            assert_eq!(content("token-b", &file_b).await, (200, b"the data of tenant b".to_vec()));
            assert_eq!(content("token-a", &file_b).await.0, 404);
            assert_eq!(content("token-b", &file_a).await.0, 404);
        };
        both_served().await;

        // 2. `autoxide backup`: database và file của mọi khách.
        let settings = || {
            let source = ConfigSource::from_pairs([
                ("DATABASE_URL", test.url()),
                ("AUTOXIDE_FILES_DIR", files_text.as_str()),
                ("AUTOXIDE_MAIL_FILE_DIR", mail_text.as_str()),
                ("AUTOXIDE_TENANCY_MODE", "multi"),
                ("AUTOXIDE_SECRET_KEY", SECRET),
                ("AUTOXIDE_MODULES", "all"),
            ]);
            crate::settings::read(&source).unwrap()
        };
        let backup = root.join("backup");
        let report = run_backup(settings(), backup.clone()).await.unwrap();
        assert!(report.contains("2 files"), "{report}");
        let tenants = [app.tenant("a").await.unwrap().id(), app.tenant("b").await.unwrap().id()];

        // 3. Sự cố: database trống lại ở đúng địa chỉ, thư mục file mất hẳn.
        lose(app.database()).await;
        std::fs::remove_dir_all(&files).unwrap();

        // 4. `autoxide restore` rồi đọc lại qua REST.
        run_restore(settings(), backup).await.unwrap();
        for tenant in tenants {
            app.registry().invalidate(tenant);
        }
        both_served().await;
        assert!(files.exists(), "the files are back in the configured storage");
        let _ = std::fs::remove_dir_all(&root);
    })
    .await
    .unwrap();
}
