//! Tổng hợp đầy đủ của `Grouped`: `having`, `limit`, sắp theo tổng,
//! `count_groups`, `page_ranked` (hoà ở ranh giới trang, đảo chiều), `group_by_expr` có giá trị gắn — và cách ly khách
//! (tổng, số nhóm, trang) — chạy giống nhau trên SQLite và Postgres. Chốt chặn lúc chạy bật cho bảng của file, nên
//! câu con của `count_groups` cũng đi qua nó.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Expr, Having, Queries as _, Record, TenantKey, count, sum};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Order, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::pagination::text_key_cursor;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_sale", scope = tenant)]
struct Sale {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    product_id: Uuid,
    channel: String,
    amount_minor: i64,
}

async fn open(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&["kernel_t_sale"]);
    let tx = all_tenants(&database).begin_write().await.unwrap();
    tx.sql(
        "CREATE TABLE kernel_t_sale (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, product_id uuid NOT NULL, \
         channel varchar(20) NOT NULL, amount_minor bigint NOT NULL)",
    )
    .execute()
    .await
    .unwrap();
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

fn product(n: u128) -> Uuid {
    Uuid::from_u128(0x100 + n)
}

async fn insert(owner: &TenantContext, rows: &[(u128, &str, i64)]) {
    let tx = owner.db().begin_write().await.unwrap();
    for (n, channel, amount) in rows {
        let row = Sale {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(owner.id()),
            product_id: product(*n),
            channel: (*channel).to_owned(),
            amount_minor: *amount,
        };
        tx.insert(row).exec().await.unwrap();
    }
    tx.commit().await.unwrap();
}

/// Khách A: tổng theo sản phẩm P1=50, P2=P3=P4=30, P5=P6=10, P7=5 (hai dòng). Khách B: cùng mã P1 và P2 với tổng
/// rất lớn — lọt sang A thì tổng, số nhóm và thứ hạng đều đổi.
async fn seed(a: &TenantContext, b: &TenantContext) {
    insert(
        a,
        &[
            (1, "web", 50),
            (2, "web", 30),
            (3, "shop", 30),
            (4, "web", 20),
            (4, "shop", 10),
            (5, "shop", 10),
            (6, "web", 10),
            (7, "web", 2),
            (7, "shop", 3),
        ],
    )
    .await;
    insert(b, &[(1, "web", 1000), (2, "shop", 999), (9, "web", 40)]).await;
}

// Tên danh sách (`c`) trong con trỏ: base64url của JSON `{"c": …, "v": …, "id": …}`.
fn cursor_column(cursor: &str) -> String {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(cursor).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    json["c"].as_str().unwrap().to_owned()
}

fn request(limit: u32, cursor: Option<String>, order: &str, counted: bool) -> PageRequest {
    let query = NaturalOrderPageQuery::new(Some(limit.to_string()), cursor, Some(order.into()))
        .with_count(counted);
    PageRequest::try_from(query).unwrap()
}

// Đi hết các trang xếp hạng của `owner`, trả các nhóm theo thứ tự và `total` của trang đầu.
async fn walk(owner: &TenantContext, order: &str) -> (Vec<(Uuid, i64)>, Option<u64>) {
    let read = owner.db().read();
    let mut seen = Vec::new();
    let mut total = None;
    let mut cursor = None;
    let mut first = true;
    loop {
        let page = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::PRODUCT_ID)
            .page_ranked(
                sum(Sale::AMOUNT_MINOR),
                Sale::PRODUCT_ID,
                &request(2, cursor, order, true),
            )
            .await
            .unwrap();
        assert!(page.data.len() <= 2);
        if first {
            total = page.pagination.total;
            first = false;
        } else {
            assert_eq!(page.pagination.total, None, "chỉ trang đầu có total");
        }
        seen.extend(page.data);
        match page.pagination.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
        assert!(seen.len() < 20, "trang không dừng");
    }
    (seen, total)
}

#[tokio::test]
async fn having_limit_va_sap_theo_tong() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();

        // Top 3 có tổng ≥ 10, nhiều trước, cùng tổng thì mã sản phẩm tăng dần.
        let top: Vec<(Uuid, i64)> = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::PRODUCT_ID)
            .having(sum(Sale::AMOUNT_MINOR).gte(10))
            .order_by_agg_desc(sum(Sale::AMOUNT_MINOR))
            .order_asc(Sale::PRODUCT_ID)
            .limit(3)
            .all()
            .await
            .unwrap();
        assert_eq!(top, vec![(product(1), 50), (product(2), 30), (product(3), 30)]);

        // Ít trước, theo số dòng rồi theo tổng: P7 và P4 có hai dòng nên đứng sau mọi nhóm một dòng.
        let fewest: Vec<(Uuid, i64)> = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, count()))
            .group_by(Sale::PRODUCT_ID)
            .order_by_agg_asc(count())
            .order_by_agg_asc(sum(Sale::AMOUNT_MINOR))
            .order_asc(Sale::PRODUCT_ID)
            .all()
            .await
            .unwrap();
        let order: Vec<Uuid> = fewest.iter().map(|row| row.0).collect();
        assert_eq!(
            order,
            vec![
                product(5),
                product(6),
                product(2),
                product(3),
                product(1),
                product(7),
                product(4)
            ]
        );

        // `any` / `!` của `Having`: tổng = 50 hoặc dưới 10; rồi phủ định của nó.
        let edges =
            Having::any().with(sum(Sale::AMOUNT_MINOR).eq(50)).with(sum(Sale::AMOUNT_MINOR).lt(10));
        let picked: Vec<(Uuid,)> = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID,))
            .group_by(Sale::PRODUCT_ID)
            .having(edges.clone())
            .order_asc(Sale::PRODUCT_ID)
            .all()
            .await
            .unwrap();
        assert_eq!(picked, vec![(product(1),), (product(7),)]);
        let rest = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID,))
            .group_by(Sale::PRODUCT_ID)
            .having(!edges)
            .count_groups()
            .await
            .unwrap();
        assert_eq!(rest, 5);

        // Hai `having` cộng dồn (AND), cùng `ne` / `gt` / `lte`.
        let middle = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID,))
            .group_by(Sale::PRODUCT_ID)
            .having(Having::all().with(sum(Sale::AMOUNT_MINOR).gt(5)))
            .having(sum(Sale::AMOUNT_MINOR).lte(30))
            .having(sum(Sale::AMOUNT_MINOR).ne(10))
            .count_groups()
            .await
            .unwrap();
        assert_eq!(middle, 3, "P2, P3, P4");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn count_groups_va_tong_rong() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let read = a.db().read();
        let none = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::PRODUCT_ID)
            .count_groups()
            .await
            .unwrap();
        assert_eq!(none, 0, "không có dòng: 0 nhóm");
        // Tổng không nhóm trên tập rỗng là 0, không NULL, trên cả hai database.
        let empty: Vec<(i64, i64)> =
            read.find::<Sale>().select((sum(Sale::AMOUNT_MINOR), count())).all().await.unwrap();
        assert_eq!(empty, vec![(0, 0)]);
        // Không `group_by`: cả danh sách chọn là một nhóm (như SQL) — 1 kể cả khi bảng rỗng; `having` loại thì 0.
        let one =
            read.find::<Sale>().select((sum(Sale::AMOUNT_MINOR),)).count_groups().await.unwrap();
        assert_eq!(one, 1);
        let rejected = read
            .find::<Sale>()
            .select((sum(Sale::AMOUNT_MINOR),))
            .having(sum(Sale::AMOUNT_MINOR).gt(0))
            .count_groups()
            .await
            .unwrap();
        assert_eq!(rejected, 0);

        seed(&a, &b).await;
        // `limit` không đổi số nhóm.
        let groups = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::PRODUCT_ID)
            .order_by_agg_desc(sum(Sale::AMOUNT_MINOR))
            .limit(2)
            .count_groups()
            .await
            .unwrap();
        assert_eq!(groups, 7);
        let filtered = read
            .find::<Sale>()
            .filter(Sale::CHANNEL.eq("shop".into()))
            .select((Sale::PRODUCT_ID,))
            .group_by(Sale::PRODUCT_ID)
            .count_groups()
            .await
            .unwrap();
        assert_eq!(filtered, 4, "P3, P4, P5, P7");
        let nothing = read
            .find::<Sale>()
            .filter(Sale::CHANNEL.eq("phone".into()))
            .select((sum(Sale::AMOUNT_MINOR),))
            .all()
            .await
            .unwrap();
        assert_eq!(nothing, vec![(0,)]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_xep_hang_hoa_o_ranh_gioi_va_dao_chieu() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;

        // Trang 2 dòng: [P1 50, P2 30] | [P3 30, P4 30] | [P5 10, P6 10] | [P7 5] — tổng 30 vắt qua ranh giới
        // trang 1/2, tổng 10 nằm trọn trang 3 nhưng con trỏ ở P4 (30) phải nhảy đúng sang 10.
        let (most_first, total) = walk(&a, "asc").await;
        let expected = vec![
            (product(1), 50),
            (product(2), 30),
            (product(3), 30),
            (product(4), 30),
            (product(5), 10),
            (product(6), 10),
            (product(7), 5),
        ];
        assert_eq!(most_first, expected);
        assert_eq!(total, Some(7));

        // `desc`: đúng thứ tự ngược lại (ít trước, cùng tổng thì khoá giảm dần).
        let (fewest_first, _) = walk(&a, "desc").await;
        let mut reversed = expected.clone();
        reversed.reverse();
        assert_eq!(fewest_first, reversed);

        // Con trỏ của bảng xếp hạng khác (tổng khác, chiều khác, khoá khác), hay khoá hỏng: 422 ở `cursor`, không
        // chạm database.
        let ranked = |rank: autoxide_kernel::db::Agg<Sale, i64>, cursor: String, order: &str| {
            let read = a.db().read();
            let order = order.to_owned();
            async move {
                // Con trỏ gắn với `order` của trang đã phát nó: chiều khác bị chặn ngay khi đọc tham số (422).
                let query = NaturalOrderPageQuery::new(Some("2".into()), Some(cursor), Some(order));
                let request = PageRequest::try_from(query)?;
                read.find::<Sale>()
                    .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
                    .group_by(Sale::PRODUCT_ID)
                    .page_ranked(rank, Sale::PRODUCT_ID, &request)
                    .await
            }
        };
        let first = a
            .db()
            .read()
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::PRODUCT_ID)
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &request(2, None, "asc", false))
            .await
            .unwrap();
        let cursor = first.pagination.next_cursor.unwrap();
        let name = cursor_column(&cursor);
        assert!(ranked(sum(Sale::AMOUNT_MINOR), cursor.clone(), "asc").await.is_ok());
        for (rank, bad, order) in [
            (count(), cursor.clone(), "asc"),
            (sum(Sale::AMOUNT_MINOR), cursor.clone(), "desc"),
            (
                sum(Sale::AMOUNT_MINOR),
                text_key_cursor("rank:channel", "[30,{\"s\":\"x\"}]", Order::Asc),
                "asc",
            ),
            (sum(Sale::AMOUNT_MINOR), text_key_cursor(&name, "[30,{\"i\":3}]", Order::Asc), "asc"),
            (sum(Sale::AMOUNT_MINOR), text_key_cursor(&name, "not json", Order::Asc), "asc"),
        ] {
            let error = ranked(rank, bad, order).await.unwrap_err();
            assert_eq!(error.kind().status(), 422, "{error:?}");
        }

        // Khoá chữ chứa NUL (lồng trong JSON của con trỏ): 422, không tới database (Postgres sẽ lỗi 500).
        let by_channel = |cursor: Option<String>| {
            let read = a.db().read();
            async move {
                read.find::<Sale>()
                    .select((Sale::CHANNEL, sum(Sale::AMOUNT_MINOR)))
                    .group_by(Sale::CHANNEL)
                    .page_ranked(
                        sum(Sale::AMOUNT_MINOR),
                        Sale::CHANNEL,
                        &request(1, cursor, "asc", false),
                    )
                    .await
            }
        };
        let channel_cursor = by_channel(None).await.unwrap().pagination.next_cursor.unwrap();
        let channel_name = cursor_column(&channel_cursor);
        let nul = text_key_cursor(&channel_name, "[112,{\"s\":\"web\\u0000\"}]", Order::Asc);
        let error = by_channel(Some(nul)).await.unwrap_err();
        assert_eq!(error.kind().status(), 422, "{error:?}");

        // Xếp theo khoá chữ (kênh) cũng chạy: web 50+30+20+10+2 = 112, shop 30+10+10+3 = 53.
        let channels = a
            .db()
            .read()
            .find::<Sale>()
            .select((Sale::CHANNEL, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::CHANNEL)
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::CHANNEL, &request(1, None, "asc", false))
            .await
            .unwrap();
        assert_eq!(channels.data, vec![("web".to_owned(), 112)]);
        let next = a
            .db()
            .read()
            .find::<Sale>()
            .select((Sale::CHANNEL, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::CHANNEL)
            .page_ranked(
                sum(Sale::AMOUNT_MINOR),
                Sale::CHANNEL,
                &request(1, channels.pagination.next_cursor, "asc", false),
            )
            .await
            .unwrap();
        assert_eq!(next.data, vec![("shop".to_owned(), 53)]);
        assert_eq!(next.pagination.next_cursor, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhom_theo_bieu_thuc_co_gia_tri_gan() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        // Biểu thức mang giá trị gắn (tham số) ở cả SELECT và GROUP BY: Postgres chỉ nhận khi nhóm theo vị trí.
        let bucket = || {
            Expr::case_when(
                Sale::CHANNEL.eq("web".into()),
                Expr::value("online".to_owned()),
                Expr::value("store".to_owned()),
            )
        };
        let read = a.db().read();
        let rows: Vec<(String, i64)> = read
            .find::<Sale>()
            .select((bucket(), sum(Sale::AMOUNT_MINOR)))
            .group_by_expr(bucket())
            .order_by_agg_desc(sum(Sale::AMOUNT_MINOR))
            .all()
            .await
            .unwrap();
        assert_eq!(rows, vec![("online".to_owned(), 112), ("store".to_owned(), 53)]);
        let groups = read
            .find::<Sale>()
            .select((bucket(), sum(Sale::AMOUNT_MINOR)))
            .group_by_expr(bucket())
            .count_groups()
            .await
            .unwrap();
        assert_eq!(groups, 2);
        // Nhóm theo biểu thức không chọn: vẫn chạy, nhóm theo chính biểu thức.
        let totals: Vec<(i64,)> = read
            .find::<Sale>()
            .select((sum(Sale::AMOUNT_MINOR),))
            .group_by_expr(bucket())
            .order_by_agg_asc(sum(Sale::AMOUNT_MINOR))
            .all()
            .await
            .unwrap();
        assert_eq!(totals, vec![(53,), (112,)]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khong_thay_nhom_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;

        // Tổng: P1 của A là 50 dù B có P1 = 1000.
        let p1: Vec<(i64,)> = a
            .db()
            .read()
            .find::<Sale>()
            .filter(Sale::PRODUCT_ID.eq(product(1)))
            .select((sum(Sale::AMOUNT_MINOR),))
            .all()
            .await
            .unwrap();
        assert_eq!(p1, vec![(50,)]);

        // HAVING: tổng ≥ 100 không có nhóm nào của A (các nhóm của B đều ≥ 999 trừ P9).
        let big = a
            .db()
            .read()
            .find::<Sale>()
            .select((Sale::PRODUCT_ID,))
            .group_by(Sale::PRODUCT_ID)
            .having(sum(Sale::AMOUNT_MINOR).gte(100))
            .count_groups()
            .await
            .unwrap();
        assert_eq!(big, 0);

        // Số nhóm (câu con) và trang xếp hạng của B: chỉ nhóm của B.
        let (ranked, total) = walk(&b, "asc").await;
        assert_eq!(ranked, vec![(product(1), 1000), (product(2), 999), (product(9), 40)]);
        assert_eq!(total, Some(3));

        // Con trỏ lấy từ trang của B đưa cho A: chỉ là một vị trí (tổng, khoá) — A vẫn chỉ thấy nhóm của mình.
        let from_b = b
            .db()
            .read()
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::PRODUCT_ID)
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &request(1, None, "asc", false))
            .await
            .unwrap();
        let on_a = a
            .db()
            .read()
            .find::<Sale>()
            .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
            .group_by(Sale::PRODUCT_ID)
            .page_ranked(
                sum(Sale::AMOUNT_MINOR),
                Sale::PRODUCT_ID,
                &request(50, from_b.pagination.next_cursor, "asc", true),
            )
            .await
            .unwrap();
        assert!(on_a.data.iter().all(|(id, _)| *id != product(9)));
        assert_eq!(on_a.data.len(), 7, "mọi nhóm của A đều < 1000, không nhóm nào của B");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn page_ranked_tu_choi_cau_dung_sai() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();
        let page = request(2, None, "asc", false);
        let grouped = || {
            read.find::<Sale>()
                .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
                .group_by(Sale::PRODUCT_ID)
        };
        // Câu đã có thứ tự hay trần: lỗi nội bộ trước khi chạy (trang sẽ lặp / bỏ nhóm).
        let ordered = grouped()
            .order_asc(Sale::PRODUCT_ID)
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &page)
            .await
            .unwrap_err();
        assert!(ordered.to_string().contains("page_ranked"), "{ordered:?}");
        let by_total = grouped()
            .order_by_agg_desc(sum(Sale::AMOUNT_MINOR))
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &page)
            .await;
        assert!(by_total.is_err());
        let limited =
            grouped().limit(3).page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &page).await;
        assert!(limited.is_err());
        // Khoá phụ không thuộc GROUP BY: lỗi nội bộ trên cả hai database (SQLite lẽ ra vẫn chạy).
        let loose =
            grouped().page_ranked(sum(Sale::AMOUNT_MINOR), Sale::CHANNEL, &page).await.unwrap_err();
        assert!(loose.to_string().contains("group_by"), "{loose:?}");
        // Thứ tự / trần đặt trên `find` TRƯỚC `select` cũng bị từ chối (ca kiểm độc lập tìm ra: trước đây trả
        // `[P7, P6]` và con trỏ bỏ qua P1–P5).
        for shaped in [
            read.find::<Sale>().order_desc(Sale::PRODUCT_ID),
            read.find::<Sale>().order_asc(Sale::AMOUNT_MINOR),
            read.find::<Sale>().limit(5),
        ] {
            let error = shaped
                .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
                .group_by(Sale::PRODUCT_ID)
                .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &page)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("page_ranked"), "{error:?}");
        }
        // Nhóm theo hơn một khoá (thêm cột, hay thêm biểu thức): khoá phụ không còn duy nhất theo nhóm — từ chối.
        let two_keys = grouped()
            .group_by(Sale::CHANNEL)
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &page)
            .await
            .unwrap_err();
        assert!(two_keys.to_string().contains("exactly"), "{two_keys:?}");
        let with_expression = grouped()
            .group_by_expr(Expr::case_when(
                Sale::CHANNEL.eq("web".into()),
                Expr::value(1_i64),
                Expr::value(0_i64),
            ))
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &page)
            .await
            .unwrap_err();
        assert!(with_expression.to_string().contains("exactly"), "{with_expression:?}");
        // `Out` của người gọi không cần chứa tổng hay khoá: kernel tự đọc ở cuối dòng.
        let ids_only = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID,))
            .group_by(Sale::PRODUCT_ID)
            .page_ranked(sum(Sale::AMOUNT_MINOR), Sale::PRODUCT_ID, &page)
            .await
            .unwrap();
        assert_eq!(ids_only.data, vec![(product(1),), (product(2),)]);
        let next = read
            .find::<Sale>()
            .select((Sale::PRODUCT_ID,))
            .group_by(Sale::PRODUCT_ID)
            .page_ranked(
                sum(Sale::AMOUNT_MINOR),
                Sale::PRODUCT_ID,
                &request(2, ids_only.pagination.next_cursor, "asc", false),
            )
            .await
            .unwrap();
        assert_eq!(next.data, vec![(product(3),), (product(4),)]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cau_con_cua_khach_khac_bi_tu_choi_o_moi_duong_moi() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let (read, read_b) = (a.db().read(), b.db().read());
        // Một biểu thức mang câu con dựng từ handle của khách B.
        let foreign = || {
            Expr::case_when(
                Sale::PRODUCT_ID.in_sub(read_b.sub(Sale::PRODUCT_ID)),
                Sale::AMOUNT_MINOR.expr(),
                Expr::value(0),
            )
        };
        let grouped = || {
            read.find::<Sale>()
                .select((Sale::PRODUCT_ID, sum(Sale::AMOUNT_MINOR)))
                .group_by(Sale::PRODUCT_ID)
        };
        let refused = |error: autoxide_kernel::error::Error| {
            assert!(error.to_string().contains("another handle"), "{error:?}");
        };
        refused(grouped().having(sum(foreign()).gt(0)).all().await.unwrap_err());
        refused(grouped().having(sum(foreign()).gt(0)).count_groups().await.unwrap_err());
        refused(grouped().order_by_agg_desc(sum(foreign())).all().await.unwrap_err());
        refused(
            grouped()
                .page_ranked(sum(foreign()), Sale::PRODUCT_ID, &request(2, None, "asc", true))
                .await
                .unwrap_err(),
        );
        refused(
            read.find::<Sale>()
                .select((sum(Sale::AMOUNT_MINOR),))
                .group_by_expr(foreign())
                .all()
                .await
                .unwrap_err(),
        );
        // Chọn biểu thức đó (đường `Selectable` của `Expr`) cũng bị từ chối.
        refused(
            read.find::<Sale>()
                .select((foreign(), sum(Sale::AMOUNT_MINOR)))
                .all()
                .await
                .unwrap_err(),
        );
    })
    .await
    .unwrap();
}
