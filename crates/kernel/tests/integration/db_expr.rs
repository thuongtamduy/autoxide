//! Lớp `db`, phần biểu thức nhỏ (K2 của `docs/research/clusters-4-7.md`): `Expr::coalesce` trong `SELECT`, `WHERE`
//! và `UPDATE … SET`; upsert có biểu thức (`ON CONFLICT … SET failures = failures + 1`) — đúng tổng khi ghi đồng
//! thời, không chạm dòng của khách khác; tìm chuỗi nguyên văn phân biệt hoa thường, giống nhau trên SQLite và
//! Postgres.

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Expr, Queries as _, Record, TenantKey, is_unique_violation};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

/// Số lần nhập sai theo số điện thoại; khoá unique KHÔNG có `tenant_id` (ca dễ ghi đè dòng của khách khác).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_strike", scope = tenant)]
struct Strike {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    phone: String,
    failures: i32,
}

/// Bộ đếm theo `(tenant_id, code)`.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_tally", scope = tenant)]
struct Tally {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    code: String,
    hits: i64,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_fact", scope = tenant)]
struct Fact {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    first_at: Option<Timestamp>,
    currency: Option<String>,
    amount: Option<i64>,
}

/// Tồn kho theo dạng của `inventory`: ngưỡng đặt lại hàng có thể trống.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_stock", scope = tenant)]
struct Stock {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    available: i64,
    reorder_point: Option<i64>,
    quantity: i64,
    released_quantity: i64,
    allocated_quantity: i64,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_word", scope = tenant)]
struct Word {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    text: String,
}

const DDL: &[&str] = &[
    "CREATE TABLE kernel_t_strike (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, phone varchar(20) NOT NULL, failures integer NOT NULL)",
    "CREATE UNIQUE INDEX kernel_t_strike_phone ON kernel_t_strike (phone)",
    "CREATE TABLE kernel_t_tally (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, code varchar(20) NOT NULL, hits bigint NOT NULL)",
    "CREATE UNIQUE INDEX kernel_t_tally_code ON kernel_t_tally (tenant_id, code)",
    "CREATE TABLE kernel_t_fact (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, first_at timestamptz NULL, currency varchar(3) NULL, amount bigint NULL)",
    "CREATE TABLE kernel_t_stock (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, available bigint NOT NULL, reorder_point bigint NULL, quantity bigint NOT NULL, released_quantity bigint NOT NULL, allocated_quantity bigint NOT NULL)",
    "CREATE TABLE kernel_t_word (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, text text NOT NULL)",
];

async fn open(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&[
        "kernel_t_strike",
        "kernel_t_tally",
        "kernel_t_fact",
        "kernel_t_stock",
        "kernel_t_word",
    ]);
    let tx = all_tenants(&database).begin_write().await.unwrap();
    for ddl in DDL {
        tx.sql(ddl).execute().await.unwrap();
    }
    tx.commit().await.unwrap();
    database
}

fn tenant(database: &Database, n: u128) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::from_u128(n)),
        format!("t{n}"),
        format!("Tenant {n}"),
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

/// Một lần nhập sai: thêm dòng `failures = 1`, hay cộng một vào dòng đang có.
async fn strike(tenant: &TenantContext, phone: &str) -> Result<u64, autoxide_kernel::error::Error> {
    let row = Strike {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        phone: phone.into(),
        failures: 1,
    };
    let tx = tenant.db().begin_write().await?;
    let changed = tx
        .insert(row)
        .on_conflict_set(
            [Strike::PHONE.key()],
            [Strike::FAILURES.set_to(Strike::FAILURES.expr() + Expr::value(1))],
        )
        .exec()
        .await;
    match changed {
        Ok(changed) => {
            tx.commit().await?;
            Ok(changed)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

async fn failures(tenant: &TenantContext, phone: &str) -> Option<i32> {
    let read = tenant.db().read();
    read.find::<Strike>()
        .filter(Strike::PHONE.eq(phone.into()))
        .one()
        .await
        .unwrap()
        .map(|s| s.failures)
}

#[tokio::test]
async fn upsert_cong_don_tuan_tu_va_dong_thoi_ra_dung_tong() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);

        assert_eq!(strike(&a, "0901").await.unwrap(), 1);
        assert_eq!(strike(&a, "0901").await.unwrap(), 1);
        assert_eq!(failures(&a, "0901").await, Some(2));

        // Nhiều transaction cùng cộng vào một khoá (kể cả lúc dòng chưa có): không lần nào mất.
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let a = a.clone();
                tokio::spawn(async move { strike(&a, "0902").await.unwrap() })
            })
            .collect();
        for task in tasks {
            assert_eq!(task.await.unwrap(), 1);
        }
        assert_eq!(failures(&a, "0902").await, Some(8));

        // Khoá có `tenant_id`: hai khách đếm riêng, đồng thời.
        let b = tenant(&database, 0xB);
        let tasks: Vec<_> = (0..10)
            .map(|index| {
                let owner = if index % 2 == 0 { a.clone() } else { b.clone() };
                tokio::spawn(async move {
                    let row = Tally {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(owner.id()),
                        code: "views".into(),
                        hits: 3,
                    };
                    let tx = owner.db().begin_write().await.unwrap();
                    tx.insert(row)
                        .on_conflict_set(
                            [Tally::TENANT_ID.key(), Tally::CODE.key()],
                            [Tally::HITS.set_to(Tally::HITS.expr() + Expr::value(3))],
                        )
                        .exec()
                        .await
                        .unwrap();
                    tx.commit().await.unwrap();
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
        for owner in [&a, &b] {
            let rows = owner.db().read().find::<Tally>().all().await.unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].hits, 15);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn upsert_co_bieu_thuc_khong_cham_dong_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        strike(&a, "0903").await.unwrap();
        strike(&a, "0903").await.unwrap();

        // Khách B va khoá unique (không có `tenant_id`) của dòng khách A: lỗi unique, dòng của A giữ nguyên.
        let error = strike(&b, "0903").await.unwrap_err();
        assert!(is_unique_violation(&error), "{error:?}");
        assert_eq!(failures(&a, "0903").await, Some(2));
        assert_eq!(failures(&b, "0903").await, None);

        // Đồng thời: A cộng dồn trong lúc B liên tục va cùng khoá — B luôn lỗi, tổng của A đúng.
        let tasks: Vec<_> = (0..8)
            .map(|index| {
                let owner = if index % 2 == 0 { a.clone() } else { b.clone() };
                tokio::spawn(async move { (index % 2 == 0, strike(&owner, "0903").await) })
            })
            .collect();
        for task in tasks {
            let (is_a, result) = task.await.unwrap();
            if is_a {
                assert_eq!(result.unwrap(), 1);
            } else {
                assert!(is_unique_violation(&result.unwrap_err()));
            }
        }
        assert_eq!(failures(&a, "0903").await, Some(6));

        // Danh sách cập nhật rỗng: lỗi rõ trước khi gửi (không phải lỗi cú pháp của database), cả hai hàm upsert.
        let row = Strike {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(a.id()),
            phone: "0903".into(),
            failures: 1,
        };
        let tx = a.db().begin_write().await.unwrap();
        let error = tx
            .insert(row.clone())
            .on_conflict_set([Strike::PHONE.key()], [])
            .exec()
            .await
            .unwrap_err();
        assert!(error.to_string().contains("empty update list"), "{error:?}");
        let error =
            tx.insert(row).on_conflict_update([Strike::PHONE.key()], []).exec().await.unwrap_err();
        assert!(error.to_string().contains("empty update list"), "{error:?}");
        tx.rollback().await.unwrap();
        assert_eq!(failures(&a, "0903").await, Some(6));
        let everyone = all_tenants(&database);
        assert_eq!(everyone.read().find::<Strike>().count().await.unwrap(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn coalesce_trong_select_where_va_update() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let early = Timestamp::from_utc(2026, 1, 1, 0, 0, 0).unwrap();
        let late = Timestamp::from_utc(2026, 6, 1, 0, 0, 0).unwrap();
        let (with, without) = (Uuid::from_u128(0xA1), Uuid::from_u128(0xA2));
        let tx = a.db().begin_write().await.unwrap();
        let key = TenantKey::new(a.id());
        tx.insert_many([
            Fact {
                id: with,
                tenant_id: key,
                first_at: Some(early),
                currency: Some("VND".into()),
                amount: Some(5),
            },
            Fact { id: without, tenant_id: key, first_at: None, currency: None, amount: None },
        ])
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        // Dòng của khách B không lọt vào kết quả của A.
        let tx = b.db().begin_write().await.unwrap();
        tx.insert(Fact {
            id: Uuid::from_u128(0xB1),
            tenant_id: TenantKey::new(b.id()),
            first_at: None,
            currency: None,
            amount: None,
        })
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();

        // SELECT: NULL lấy giá trị dự phòng, không NULL giữ nguyên; dự phòng không NULL thì kiểu đọc không `Option`.
        let read = a.db().read();
        let rows: Vec<(Uuid, String, i64)> = read
            .find::<Fact>()
            .select((
                Fact::ID,
                Expr::coalesce(Fact::CURRENCY, Expr::value(String::new())),
                Expr::coalesce(Fact::AMOUNT, Expr::value(0_i64)),
            ))
            .order_asc(Fact::ID)
            .all()
            .await
            .unwrap();
        assert_eq!(rows, vec![(with, "VND".into(), 5), (without, String::new(), 0)]);

        // WHERE.
        let empty = read
            .find::<Fact>()
            .filter(
                Expr::coalesce(Fact::CURRENCY, Expr::value(String::new()))
                    .eq(Expr::value(String::new())),
            )
            .all()
            .await
            .unwrap();
        assert_eq!(empty.iter().map(|f| f.id).collect::<Vec<_>>(), vec![without]);
        let positive = read
            .find::<Fact>()
            .filter(Expr::coalesce(Fact::AMOUNT, Expr::value(0_i64)).gt(Expr::value(0_i64)))
            .count()
            .await
            .unwrap();
        assert_eq!(positive, 1);

        // UPDATE … SET first_at = COALESCE(first_at, :late): chỉ dòng còn NULL nhận giá trị mới.
        let tx = a.db().begin_write().await.unwrap();
        let changed = tx
            .update::<Fact>()
            .set_expr(Fact::FIRST_AT, Expr::coalesce(Fact::FIRST_AT, Expr::value(Some(late))))
            .exec()
            .await
            .unwrap();
        assert_eq!(changed, 2);
        tx.commit().await.unwrap();
        let rows = read.find::<Fact>().order_asc(Fact::ID).all().await.unwrap();
        assert_eq!(rows[0].first_at, Some(early));
        assert_eq!(rows[1].first_at, Some(late));
        let of_b = b.db().read().find::<Fact>().one().await.unwrap().unwrap();
        assert_eq!(of_b.first_at, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tim_chuoi_nguyen_van_phan_biet_hoa_thuong_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let words = ["Áo Thun", "áo thun", "a_b", "axb", "50%", "500", r"c:\x", "Đà Lạt"];
        let tx = a.db().begin_write().await.unwrap();
        tx.insert_many(words.iter().enumerate().map(|(n, text)| Word {
            id: Uuid::from_u128(0xA00 + n as u128),
            tenant_id: TenantKey::new(a.id()),
            text: (*text).into(),
        }))
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let tx = b.db().begin_write().await.unwrap();
        tx.insert(Word {
            id: Uuid::from_u128(0xB00),
            tenant_id: TenantKey::new(b.id()),
            text: "Áo Thun".into(),
        })
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let read = a.db().read();
        let found = async |condition| -> Vec<String> {
            let mut texts: Vec<String> = read
                .find::<Word>()
                .filter(condition)
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|w| w.text)
                .collect();
            texts.sort();
            texts
        };

        // Hoa thường và dấu là khác nhau (SQLite `LIKE` mặc định bỏ qua hoa thường ASCII — không được ở đây).
        assert_eq!(found(Word::TEXT.contains_verbatim("Thun")).await, vec!["Áo Thun"]);
        assert_eq!(found(Word::TEXT.contains_verbatim("thun")).await, vec!["áo thun"]);
        assert_eq!(found(Word::TEXT.contains_verbatim("THUN")).await, Vec::<String>::new());
        assert_eq!(found(Word::TEXT.starts_with_verbatim("Áo")).await, vec!["Áo Thun"]);
        assert_eq!(found(Word::TEXT.starts_with_verbatim("áo")).await, vec!["áo thun"]);
        assert_eq!(found(Word::TEXT.starts_with_verbatim("Đà")).await, vec!["Đà Lạt"]);
        assert_eq!(found(Word::TEXT.starts_with_verbatim("đà")).await, Vec::<String>::new());
        // Ký tự đại diện trong đầu vào là ký tự thường.
        assert_eq!(found(Word::TEXT.starts_with_verbatim("a_b")).await, vec!["a_b"]);
        assert_eq!(found(Word::TEXT.contains_verbatim("_")).await, vec!["a_b"]);
        assert_eq!(found(Word::TEXT.contains_verbatim("0%")).await, vec!["50%"]);
        assert_eq!(found(Word::TEXT.starts_with_verbatim(r"c:\")).await, vec![r"c:\x"]);
        // Chuỗi rỗng khớp mọi dòng của khách (không dòng nào của khách khác).
        assert_eq!(found(Word::TEXT.contains_verbatim("")).await.len(), words.len());
        assert_eq!(found(Word::TEXT.starts_with_verbatim("")).await.len(), words.len());
        // Bản cũ vẫn bỏ qua hoa thường ASCII.
        assert_eq!(found(Word::TEXT.contains("THUN")).await, vec!["Áo Thun", "áo thun"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_sanh_hai_bieu_thuc_cung_record_null_khong_khop() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        // (available, reorder_point, quantity, released, allocated)
        let shapes = [
            (5, Some(10), 10, 2, 7),   // dưới ngưỡng; 7 < 8
            (10, Some(10), 10, 0, 10), // đúng ngưỡng; 10 < 10 sai
            (20, Some(10), 10, 5, 4),  // trên ngưỡng; 4 < 5
            (0, None, 3, 3, 0),        // không có ngưỡng: không khớp; 0 < 0 sai
        ];
        for (owner, base) in [(&a, 0xA10_u128), (&b, 0xB10)] {
            let tx = owner.db().begin_write().await.unwrap();
            tx.insert_many(shapes.iter().enumerate().map(
                |(
                    n,
                    &(available, reorder_point, quantity, released_quantity, allocated_quantity),
                )| Stock {
                    id: Uuid::from_u128(base + n as u128),
                    tenant_id: TenantKey::new(owner.id()),
                    available,
                    reorder_point,
                    quantity,
                    released_quantity,
                    allocated_quantity,
                },
            ))
            .exec()
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let read = a.db().read();
        let ids = async |condition| -> Vec<u128> {
            let mut ids: Vec<u128> = read
                .find::<Stock>()
                .filter(condition)
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|s| s.id.as_u128())
                .collect();
            ids.sort_unstable();
            ids
        };

        // Cột không NULL so với cột NULL được (hai chiều); NULL không khớp với phép nào, kể cả `<>`.
        let low = ids(Stock::AVAILABLE.expr().lte(Stock::REORDER_POINT)).await;
        assert_eq!(low, vec![0xA10, 0xA11]);
        assert_eq!(ids(Stock::REORDER_POINT.expr().gte(Stock::AVAILABLE)).await, low);
        assert_eq!(ids(Stock::AVAILABLE.expr().gt(Stock::REORDER_POINT)).await, vec![0xA12]);
        assert_eq!(ids(Stock::AVAILABLE.expr().ne(Stock::REORDER_POINT)).await, vec![0xA10, 0xA12]);
        assert_eq!(ids(Stock::AVAILABLE.expr().eq(Stock::REORDER_POINT)).await, vec![0xA11]);
        // Vế phải là phép tính.
        let short = Stock::ALLOCATED_QUANTITY
            .expr()
            .lt(Stock::QUANTITY.expr() - Stock::RELEASED_QUANTITY.expr());
        assert_eq!(ids(short).await, vec![0xA10, 0xA12]);
        // So với hằng.
        assert_eq!(ids(Stock::AVAILABLE.expr().gte(Expr::value(10_i64))).await, vec![0xA11, 0xA12]);
        // Dòng giống hệt của khách B không lọt vào (handle lọc khách cả khi điều kiện so hai cột).
        let count =
            read.find::<Stock>().filter(Stock::AVAILABLE.expr().lte(Stock::REORDER_POINT)).count();
        assert_eq!(count.await.unwrap(), 2);
    })
    .await
    .unwrap();
}
