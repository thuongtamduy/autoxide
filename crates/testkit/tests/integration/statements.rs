//! `TestDatabase::statements` đếm câu chạy qua `Database` mở bằng `connect` (đọc lẫn ghi, cả SQLite và Postgres), chỉ
//! trong khối đo; câu trước khối đo không tính.

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;

#[tokio::test]
async fn dem_cau_doc_va_ghi_trong_khoi_do() {
    TestDatabase::run(async |test| {
        let database = test.connect().await.unwrap();
        let all = autoxide_testkit::all_tenants(&database);
        all.read().sql("SELECT 1").all::<(i32,)>().await.unwrap();
        let ((), statements) = test
            .statements(async {
                all.read().sql("SELECT 2").all::<(i32,)>().await.unwrap();
                let write = all.begin_write().await.unwrap();
                write.sql("SELECT 3").all::<(i32,)>().await.unwrap();
                write.sql("CREATE TABLE counted (id INTEGER)").execute().await.unwrap();
                write.sql("INSERT INTO counted (id) VALUES (1)").execute().await.unwrap();
                write.commit().await.unwrap();
            })
            .await;
        let selects: Vec<&String> =
            statements.iter().filter(|sql| sql.starts_with("SELECT")).collect();
        assert_eq!(selects.len(), 2, "{statements:#?}");
        assert!(selects[0].contains('2') && selects[1].contains('3'), "{statements:#?}");
        assert_eq!(
            statements.iter().filter(|sql| sql.starts_with("INSERT INTO counted")).count(),
            1,
            "{statements:#?}"
        );
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}
