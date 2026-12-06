//! Câu SQL đã biên dịch được dùng lại với tham số khác (G16 hiệu năng).
//!
//! Kết nối giữ câu đã biên dịch trong cache (sqlx) và chỉ bind tham số mới ở lần chạy sau. Hai dạng câu
//! nóng nhất của Autoxide là `cột = ?` (tìm theo khoá, theo khách) và `LIMIT ?` (mọi danh sách có
//! pagination). Trên SQLite, build bật `SQLITE_ENABLE_QPSG` (`.cargo/config.toml`) để SQLite không
//! biên dịch lại hai dạng câu đó ở mỗi lần chạy; file này giữ hai điều:
//!
//! 1. kết quả vẫn đúng khi cùng một câu chạy lại nhiều lần với tham số khác nhau (kể cả 0 và 1 —
//!    SQLite xử lý riêng hai giá trị này khi lập kế hoạch) — trên cả hai database;
//! 2. binary SQLite trong workspace thật sự được build với QPSG (thiếu thì mỗi request tốn gấp đôi
//!    CPU mà không test nào khác đỏ).

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{ColumnDef, Expr, ExprTrait as _, Index, Order, Query, Table};

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let config = reader.finish(config).unwrap().0;
    Database::connect(&config).await.unwrap()
}

/// Bảng `reuse_item(id, tag)` có index `(tag, id)`, 24 dòng: `tag = id % 4`.
async fn seed(connection: &impl ConnectionTrait) {
    let create = Table::create()
        .table("reuse_item")
        .col(ColumnDef::new("id").integer().not_null().primary_key())
        .col(ColumnDef::new("tag").integer().not_null())
        .to_owned();
    connection.execute(&create).await.unwrap();
    let index = Index::create()
        .name("reuse_item_tag_id")
        .table("reuse_item")
        .col("tag")
        .col("id")
        .to_owned();
    connection.execute(&index).await.unwrap();
    let mut insert = Query::insert().into_table("reuse_item").columns(["id", "tag"]).to_owned();
    for id in 1..=24 {
        insert.values_panic([id.into(), (id % 4).into()]);
    }
    connection.execute(&insert).await.unwrap();
}

/// `SELECT id FROM reuse_item WHERE tag = ? AND id > ? ORDER BY id LIMIT ?` — cùng chữ SQL mỗi lần,
/// chỉ tham số đổi, nên kết nối dùng lại câu đã biên dịch.
async fn page(connection: &impl ConnectionTrait, tag: i32, after: i32, limit: u64) -> Vec<i32> {
    let select = Query::select()
        .column("id")
        .from("reuse_item")
        .and_where(Expr::col("tag").eq(tag))
        .and_where(Expr::col("id").gt(after))
        .order_by("id", Order::Asc)
        .limit(limit)
        .to_owned();
    let rows = connection.query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get::<i32>("", "id").unwrap()).collect()
}

/// Kết quả mong đợi tính trong Rust.
fn expected(tag: i32, after: i32, limit: u64) -> Vec<i32> {
    (1..=24).filter(|id| id % 4 == tag && *id > after).take(limit as usize).collect()
}

/// Bộ tham số xen kẽ: giá trị 0 / 1 và giá trị khác, `LIMIT` nhỏ, lớn, 0 — mỗi lần đổi đều phải
/// cho đúng kết quả của tham số MỚI, không phải của lần trước.
const CASES: [(i32, i32, u64); 10] = [
    (0, 0, 1),
    (1, 0, 5),
    (2, 3, 2),
    (0, 4, 10),
    (1, 1, 0),
    (3, 0, 100),
    (1, 5, 1),
    (0, 0, 1),
    (2, 0, 6),
    (3, 20, 3),
];

#[tokio::test]
async fn cung_cau_chay_lai_voi_tham_so_khac_cho_dung_ket_qua() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        seed(db.write()).await;

        // Một transaction = một kết nối: chắc chắn câu được lấy lại từ cache của chính kết nối đó.
        let transaction = db.begin_write().await.unwrap();
        for _ in 0..3 {
            for (tag, after, limit) in CASES {
                assert_eq!(
                    page(&transaction, tag, after, limit).await,
                    expected(tag, after, limit),
                    "tag = {tag}, id > {after}, LIMIT {limit}"
                );
            }
        }
        transaction.rollback().await.unwrap();

        // Pool đọc: các kết nối khác nhau, mỗi kết nối cũng chạy lại câu đã có trong cache.
        for _ in 0..3 {
            for (tag, after, limit) in CASES {
                assert_eq!(page(db.read(), tag, after, limit).await, expected(tag, after, limit));
            }
        }
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sqlite_build_bat_qpsg() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let used = db.sqlite_compile_option("ENABLE_QPSG").await.unwrap();
        if database.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
            assert_eq!(
                used,
                Some(true),
                "SQLite đi kèm phải build với SQLITE_ENABLE_QPSG (LIBSQLITE3_FLAGS trong .cargo/config.toml); \
                 thiếu thì SQLite biên dịch lại câu `cột = ?` và `LIMIT ?` ở mọi lần chạy"
            );
            // Đối chứng: hàm đọc đúng tuỳ chọn, không phải luôn trả `true`.
            assert_eq!(db.sqlite_compile_option("OMIT_NOT_A_REAL_OPTION").await.unwrap(), Some(false));
        } else {
            // Postgres không có khái niệm này: kế hoạch của câu đã chuẩn bị do Postgres tự quản lý.
            assert_eq!(used, None);
        }
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}
