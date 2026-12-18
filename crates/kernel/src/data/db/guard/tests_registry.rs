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
