//! Tests of the register of tenant tables the runtime tenant guard reads from the live schema.

use super::*;

const TENANT: Uuid = Uuid::from_u128(7);

// Sổ bảng cấp khách đọc schema trên database chính: bản sao đọc trễ (chưa có bảng vừa tạo) từng làm bảng đó lọt
// khỏi chốt chặn — câu thiếu lọc khách trên nó đi thẳng tới database.
#[tokio::test]
async fn bang_khach_doc_tren_database_chinh_khi_co_ban_sao_doc() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let mut pairs = vec![("DATABASE_URL", test.url().to_owned())];
        if test.url().starts_with("postgres") {
            pairs.push(("DATABASE_READ_URL", test.extra_database().await.unwrap()));
        }
        let source = crate::config::ConfigSource::from_pairs(
            pairs.iter().map(|(name, value)| (*name, value.as_str())),
        );
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::DatabaseConfig::read(&mut reader);
        let database =
            crate::database::Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let backend = database.write().get_database_backend();
        use sea_orm::ConnectionTrait as _;
        // Bảng tên có chữ hoa (Postgres giữ đúng chữ của `"Tmodguard_Upper"`), view (SQLite) và materialized view
        // (Postgres) có cột `tenant_id`: sổ cũng phải có.
        let view = if backend == DbBackend::Postgres { "MATERIALIZED VIEW" } else { "VIEW" };
        let columns = "(id INTEGER PRIMARY KEY, tenant_id uuid NOT NULL)";
        for create in [
            format!("CREATE TABLE tmodguard_items {columns}"),
            format!("CREATE TABLE \"Tmodguard_Upper\" {columns}"),
            format!("CREATE {view} tmodguard_view AS SELECT id, tenant_id FROM tmodguard_items"),
        ] {
            let statement = crate::database::statement(backend, &create, Vec::<Value>::new());
            database.write().execute_raw(statement).await.unwrap();
        }
        register_live_tenant_tables(&database).await.unwrap();
        for table in ["tmodguard_items", "\"Tmodguard_Upper\"", "tmodguard_view"] {
            let sql = format!("SELECT id FROM {table}");
            let unfiltered = crate::database::statement(backend, &sql, Vec::<Value>::new());
            assert!(
                check(Some(TENANT), &unfiltered).is_err(),
                "the new tenant table is guarded: {table}"
            );
        }
        let problems = super::super::check::problems(
            &database,
            "tmodguard",
            &[super::super::check::RecordInfo {
                table: "tmodguard_items",
                tenant: true,
                columns: &["id", "tenant_id"],
                nullable: &[false, false],
                soft_delete: false,
            }],
            &[],
        )
        .await
        .unwrap();
        assert!(problems.is_empty(), "{problems:?}");
    })
    .await
    .unwrap();
}

// Sổ chỉ mục "contains" đọc từ schema thật (SQLite: bảng FTS5 + trigger `<chỉ mục>_insert` kernel tạo trên bảng gốc):
// chỉ mục của bảng khách chỉ đọc được theo dạng kernel dựng; bảng FTS5 không đọc được bảng gốc (thiếu trigger) luôn
// bị từ chối. Postgres không có bảng như vậy (chỉ mục là index GIN): sổ rỗng, câu thường không đổi.
#[tokio::test]
async fn so_chi_muc_contains_doc_tu_schema() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let source = crate::config::ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::DatabaseConfig::read(&mut reader);
        let database =
            crate::database::Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let backend = database.write().get_database_backend();
        use sea_orm::ConnectionTrait as _;
        let mut ddl = vec![
            "CREATE TABLE tmodtext_note (id INTEGER PRIMARY KEY, tenant_id uuid NOT NULL, title TEXT NOT NULL)"
                .to_owned(),
        ];
        if backend == DbBackend::Sqlite {
            ddl.extend([
                "CREATE VIRTUAL TABLE tmodtext_note_title_text USING fts5(title, content='', \
                 contentless_delete=1, tokenize='trigram')"
                    .to_owned(),
                "CREATE TRIGGER tmodtext_note_title_text_insert AFTER INSERT ON tmodtext_note BEGIN \
                 INSERT INTO tmodtext_note_title_text(rowid, title) VALUES (new.rowid, new.title); END"
                    .to_owned(),
                "CREATE VIRTUAL TABLE tmodtext_orphan_text USING fts5(title, tokenize='trigram')".to_owned(),
            ]);
        }
        for create in &ddl {
            let statement = crate::database::statement(backend, create, Vec::<Value>::new());
            database.write().execute_raw(statement).await.unwrap();
        }
        register_live_tenant_tables(&database).await.unwrap();
        let run = |sql: &str| {
            let values = vec![Value::from("abc"), Value::from(TENANT)];
            check(Some(TENANT), &crate::database::statement(backend, sql, values))
        };
        if backend == DbBackend::Sqlite {
            let kernel = r#"SELECT "tmodtext_note".* FROM (SELECT rowid AS "rowid" FROM "tmodtext_note_title_text" WHERE "tmodtext_note_title_text" MATCH ?) AS "m" CROSS JOIN "tmodtext_note" WHERE "tmodtext_note".rowid = "m"."rowid" AND "tmodtext_note"."tenant_id" = ?"#;
            assert!(run(kernel).is_ok());
            for sql in [
                "SELECT rowid FROM tmodtext_note_title_text WHERE tmodtext_note_title_text MATCH ?",
                "SELECT block FROM tmodtext_note_title_text_data",
                "SELECT rowid FROM tmodtext_orphan_text WHERE tmodtext_orphan_text MATCH ?",
                "SELECT * FROM tmodtext_orphan_text_docsize",
            ] {
                assert!(run(sql).is_err(), "{sql}");
            }
        }
        let filtered = if backend == DbBackend::Postgres {
            "SELECT id FROM tmodtext_note WHERE title = $1 AND tenant_id = $2"
        } else {
            "SELECT id FROM tmodtext_note WHERE title = ? AND tenant_id = ?"
        };
        assert!(run(filtered).is_ok());
        assert!(run("SELECT id FROM tmodtext_note").is_err());
    })
    .await
    .unwrap();
}
