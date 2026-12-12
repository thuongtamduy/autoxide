//! Pagination theo UUIDv7 phải cho cùng kết quả trên SQLite và Postgres. Gate
//! chạy file này trên cả hai.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
// Clippy chỉ tự miễn cho hàm `#[test]`, không miễn cho hàm phụ, nên khai ở đây.
// Trong `src/` thì KHÔNG được khai dòng này (`cargo xtask check` chặn).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record};
use autoxide_kernel::pagination::{Order, Page, PageRequest};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, control_plane, register_control_plane};
use uuid::Uuid;

// Bảng control-plane (`scope = global`): trang theo `Find::page`, cùng con đường mà mọi danh sách của kernel đi.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_item", scope = global)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    kind: String,
}

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let db = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_control_plane(&["kernel_t_item"]);
    let tx = all_tenants(&db).begin_write().await.unwrap();
    tx.sql("CREATE TABLE kernel_t_item (id uuid PRIMARY KEY, kind varchar(10) NOT NULL)")
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
    db
}

/// Thêm `count` dòng, xen kẽ kind `a` / `b`; trả về ID theo thứ tự tạo.
async fn insert_items(db: &Database, count: usize) -> Vec<Uuid> {
    let tx = control_plane(db, "kernel").begin_write().await.unwrap();
    let mut ids = Vec::new();
    for index in 0..count {
        let id = Uuid::now_v7();
        let kind = if index % 2 == 0 { "a" } else { "b" };
        tx.insert(Item { id, kind: kind.to_owned() }).exec().await.unwrap();
        ids.push(id);
    }
    tx.commit().await.unwrap();
    ids
}

async fn page(db: &Database, request: &PageRequest) -> Page<Item> {
    let control = control_plane(db, "kernel");
    control.read().find::<Item>().page(Item::ID, request).await.unwrap()
}

/// Trang của các dòng kind `a`.
async fn page_of_a(db: &Database, request: &PageRequest) -> Page<Item> {
    let control = control_plane(db, "kernel");
    let only_a = Item::KIND.eq("a".to_owned());
    control.read().find::<Item>().filter(only_a).page(Item::ID, request).await.unwrap()
}

/// Lật hết các trang theo `next_cursor`; trả về (ID theo thứ tự nhận, số trang).
/// The request for the page after `cursor` (a `next_cursor`), with the limit and order of `request`.
fn follow(request: &PageRequest, cursor: String) -> PageRequest {
    let order = if request.order() == Order::Asc { "asc" } else { "desc" };
    PageRequest::try_from(autoxide_kernel::pagination::PageQuery::new(
        Some(request.limit().to_string()),
        Some(cursor),
        Some(order.to_owned()),
    ))
    .unwrap()
}

async fn walk(db: &Database, limit: u32, order: Order) -> (Vec<Uuid>, usize) {
    let mut request = PageRequest::first(limit, order);
    let (mut ids, mut pages) = (Vec::new(), 0);
    loop {
        let page = page(db, &request).await;
        pages += 1;
        assert!(page.data.len() <= limit as usize);
        assert_eq!(page.pagination.limit, limit);
        ids.extend(page.data.iter().map(|row| row.id));
        match page.pagination.next_cursor {
            Some(cursor) => request = follow(&request, cursor),
            None => return (ids, pages),
        }
    }
}

#[tokio::test]
async fn lat_het_cac_trang_theo_ca_hai_chieu() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let created = insert_items(&db, 25).await;

        let (ascending, pages) = walk(&db, 10, Order::Asc).await;
        assert_eq!(ascending, created);
        assert_eq!(pages, 3);

        let (descending, pages) = walk(&db, 10, Order::Desc).await;
        let mut newest_first = created.clone();
        newest_first.reverse();
        assert_eq!(descending, newest_first);
        assert_eq!(pages, 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_dong_chia_het_cho_limit_thi_khong_co_trang_rong_thua() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        insert_items(&db, 20).await;

        let (ids, pages) = walk(&db, 10, Order::Asc).await;

        // Trang thứ hai đầy và là trang cuối: `next_cursor` phải là null ngay, chứ
        // không dẫn client tới một trang thứ ba rỗng.
        assert_eq!((ids.len(), pages), (20, 2));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bang_rong_thi_mot_trang_rong_khong_con_tro() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;

        let page = page(&db, &PageRequest::default()).await;

        assert!(page.data.is_empty());
        assert_eq!(page.pagination.next_cursor, None);
        assert_eq!(page.pagination.limit, 50);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dieu_kien_loc_duoc_giu_qua_cac_trang() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let created = insert_items(&db, 25).await;
        // Kind `a` là các dòng ở vị trí chẵn: 13 dòng.
        let expected: Vec<Uuid> = created.iter().copied().step_by(2).collect();

        let mut request = PageRequest::first(5, Order::Asc);
        let mut ids = Vec::new();
        loop {
            let page = page_of_a(&db, &request).await;
            assert!(page.data.iter().all(|row| row.kind == "a"));
            ids.extend(page.data.iter().map(|row| row.id));
            match page.pagination.next_cursor {
                Some(cursor) => request = follow(&request, cursor),
                None => break,
            }
        }

        assert_eq!(ids, expected);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn du_lieu_them_giua_chung_khong_lam_trung_hay_sot() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let mut created = insert_items(&db, 15).await;

        // Client lấy trang đầu…
        let first = page(&db, &PageRequest::first(10, Order::Asc)).await;
        // …rồi có dữ liệu mới được thêm trước khi client lấy trang kế.
        created.extend(insert_items(&db, 3).await);
        let cursor = first.pagination.next_cursor.clone().unwrap();
        let second = page(&db, &follow(&PageRequest::first(10, Order::Asc), cursor)).await;

        let seen: Vec<Uuid> = first.data.iter().chain(&second.data).map(|row| row.id).collect();
        // Mọi dòng xuất hiện đúng một lần, theo thứ tự tạo, gồm cả dòng mới.
        assert_eq!(seen, created);
        assert_eq!(second.pagination.next_cursor, None);

        // Chiều mới-nhất-trước: dòng mới chen vào ĐẦU danh sách không đẩy dòng cũ
        // sang trang sau thành trùng (lỗi kinh điển của pagination kiểu OFFSET).
        let first = page(&db, &PageRequest::first(10, Order::Desc)).await;
        insert_items(&db, 4).await;
        let cursor = first.pagination.next_cursor.clone().unwrap();
        let second = page(&db, &follow(&PageRequest::first(10, Order::Desc), cursor)).await;
        let mut expected = created.clone();
        expected.reverse();
        let seen: Vec<Uuid> = first.data.iter().chain(&second.data).map(|row| row.id).collect();
        assert_eq!(seen, expected);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn count_tra_tong_so_khop_bo_loc_o_trang_dau() {
    use autoxide_kernel::pagination::PageQuery;

    TestDatabase::run(async |database| {
        let db = connect(database).await;
        insert_items(&db, 7).await;
        let request = PageRequest::try_from(
            PageQuery::new(Some("2".to_owned()), None, None).with_count(true),
        )
        .unwrap();

        let first = page_of_a(&db, &request).await;
        assert_eq!(first.data.len(), 2);
        assert_eq!(first.pagination.total, Some(4));
        // Trang sau không đếm lại.
        let cursor = first.pagination.next_cursor.unwrap();
        let next = PageQuery::new(Some("2".to_owned()), Some(cursor), None).with_count(true);
        let next = PageRequest::try_from(next).unwrap();
        let second = page_of_a(&db, &next).await;
        assert_eq!(second.pagination.total, None);
        // Không hỏi thì không đếm.
        let plain = PageRequest::first(2, Order::Desc);
        let page = page_of_a(&db, &plain).await;
        assert_eq!(page.pagination.total, None);
    })
    .await
    .unwrap();
}
