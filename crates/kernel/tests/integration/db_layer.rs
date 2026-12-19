//! Lớp `db`: những hình dạng truy vấn khó nhất của module (sổ cái, tồn kho, báo
//! cáo, bộ lọc thuộc tính của catalog), khoá, upsert, SQL viết tay — và cách ly khách — chạy giống nhau trên
//! SQLite và Postgres. Bảng tên `kernel_…` vì crate đang biên dịch là `autoxide-kernel` (derive kiểm tiền tố).

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::collections::HashMap;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{
    Bounds, Cond, Expr, Queries as _, Record, TenantKey, is_unique_violation, max, sum,
};
use autoxide_kernel::pagination::{Order, PageQuery, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{
    all_tenants, control_plane, register_control_plane, register_tenant_tables,
};
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_line", scope = tenant)]
struct Line {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    account_id: Uuid,
    side: String,
    amount_minor: i64,
    effective_date: Date,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_period", scope = tenant)]
struct Period {
    id: Uuid,
    tenant_id: TenantKey,
    closed: bool,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_reservation_line", scope = tenant)]
struct ResLine {
    id: Uuid,
    tenant_id: TenantKey,
    reservation_id: Uuid,
    level_id: Uuid,
    quantity: i64,
    fulfilled_quantity: i64,
    released_quantity: i64,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_level", scope = tenant)]
struct Level {
    id: Uuid,
    tenant_id: TenantKey,
    code: String,
    on_hand: i64,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_daily", scope = tenant)]
struct Daily {
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    local_day: Date,
    currency: String,
    amount_minor: i64,
    fact_count: i64,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_entry", scope = tenant)]
struct Entry {
    id: Uuid,
    tenant_id: TenantKey,
    product_id: Uuid,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_product_attribute", scope = tenant)]
struct ProductAttr {
    id: Uuid,
    tenant_id: TenantKey,
    product_id: Uuid,
    attribute_id: Uuid,
    value_text: Option<String>,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_translation", scope = tenant)]
struct Translation {
    id: Uuid,
    tenant_id: TenantKey,
    product_id: Uuid,
    locale: String,
    search_key: String,
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_plan", scope = global)]
struct Plan {
    id: Uuid,
    code: String,
}

/// Cột `INTEGER` (`i32`): bộ đếm số lần thử, số lần bị trả về.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_counter", scope = tenant)]
struct Counter {
    id: Uuid,
    tenant_id: TenantKey,
    attempts: i32,
}

const DDL: &[&str] = &[
    "CREATE TABLE kernel_t_line (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, account_id uuid NOT NULL, side varchar(8) NOT NULL, amount_minor bigint NOT NULL, effective_date date NOT NULL)",
    "CREATE TABLE kernel_t_period (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, closed boolean NOT NULL)",
    "CREATE TABLE kernel_t_reservation_line (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, reservation_id uuid NOT NULL, level_id uuid NOT NULL, quantity bigint NOT NULL, fulfilled_quantity bigint NOT NULL, released_quantity bigint NOT NULL)",
    // Khoá unique KHÔNG có tenant_id: ca mà upsert dễ ghi đè dòng của khách khác.
    "CREATE TABLE kernel_t_level (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, code varchar(40) NOT NULL, on_hand bigint NOT NULL)",
    "CREATE UNIQUE INDEX kernel_t_level_code ON kernel_t_level (code)",
    "CREATE TABLE kernel_t_daily (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, org_id uuid NOT NULL, local_day date NOT NULL, currency varchar(3) NOT NULL, amount_minor bigint NOT NULL, fact_count bigint NOT NULL)",
    "CREATE TABLE kernel_t_entry (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, product_id uuid NOT NULL)",
    "CREATE TABLE kernel_t_product_attribute (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, product_id uuid NOT NULL, attribute_id uuid NOT NULL, value_text text NULL)",
    "CREATE TABLE kernel_t_translation (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, product_id uuid NOT NULL, locale varchar(10) NOT NULL, search_key text NOT NULL)",
    "CREATE TABLE kernel_t_plan (id uuid PRIMARY KEY, code varchar(20) NOT NULL)",
    "CREATE TABLE kernel_t_counter (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, attempts integer NOT NULL)",
];

async fn open(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    // Bảng control-plane của file này (trong app thật: `Manifest::control_plane_tables`).
    register_control_plane(&["kernel_t_plan"]);
    // Bảng cấp khách cho chốt chặn lúc chạy (trong app thật: record `scope = tenant` của `Manifest::records`).
    register_tenant_tables(&[
        "kernel_t_line",
        "kernel_t_period",
        "kernel_t_reservation_line",
        "kernel_t_level",
        "kernel_t_daily",
        "kernel_t_entry",
        "kernel_t_product_attribute",
        "kernel_t_translation",
        "kernel_t_counter",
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

fn day(text: &str) -> Date {
    Date::parse_from_str(text, "%Y-%m-%d").unwrap()
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// Hai khách có dữ liệu cùng hình dạng: khách A ở `0x1000 + n`, khách B ở `0x2000 + n`.
async fn seed(a: &TenantContext, b: &TenantContext) {
    for (ctx, base) in [(a, 0x1000_u128), (b, 0x2000_u128)] {
        let key = TenantKey::new(ctx.id());
        let tx = ctx.db().begin_write().await.unwrap();
        let account = id(base + 0x1);
        let lines = [
            (0x10, "debit", 500, "2026-01-05"),
            (0x11, "credit", 200, "2026-01-06"),
            (0x12, "debit", 1_000, "2026-02-01"),
        ]
        .map(|(n, side, amount, date)| Line {
            id: id(base + n),
            tenant_id: key,
            account_id: account,
            side: side.into(),
            amount_minor: amount,
            effective_date: day(date),
        });
        assert_eq!(tx.insert_many(lines).exec().await.unwrap(), 3);
        tx.insert(Period { id: id(base + 0x20), tenant_id: key, closed: false })
            .exec()
            .await
            .unwrap();
        for (n, reservation, level, q, f, r) in
            [(0x30, 0x31, 0x40, 10, 3, 2), (0x32, 0x33, 0x40, 4, 0, 0), (0x34, 0x35, 0x41, 7, 7, 0)]
        {
            let row = ResLine {
                id: id(base + n),
                tenant_id: key,
                reservation_id: id(base + reservation),
                level_id: id(base + level),
                quantity: q,
                fulfilled_quantity: f,
                released_quantity: r,
            };
            tx.insert(row).exec().await.unwrap();
        }
        tx.insert(Level {
            id: id(base + 0x40),
            tenant_id: key,
            code: format!("L-{base:x}"),
            on_hand: 5,
        })
        .exec()
        .await
        .unwrap();
        for (n, org, date, currency, amount, facts) in [
            (0x50, 0x1, "2026-03-01", "VND", 100, 1),
            (0x51, 0x1, "2026-03-01", "VND", 250, 2),
            (0x52, 0x2, "2026-03-02", "USD", 7, 1),
        ] {
            let row = Daily {
                id: id(base + n),
                tenant_id: key,
                org_id: id(base + org),
                local_day: day(date),
                currency: currency.into(),
                amount_minor: amount,
                fact_count: facts,
            };
            tx.insert(row).exec().await.unwrap();
        }
        let colour = id(0xC0);
        for (n, product, text, search) in [
            (0x60, 0x70, "red", "ao thun 100%_cotton"),
            (0x61, 0x71, "blue", "ao khoac"),
            (0x62, 0x72, "red", "quan jean"),
        ] {
            tx.insert(Entry { id: id(base + n), tenant_id: key, product_id: id(base + product) })
                .exec()
                .await
                .unwrap();
            let attribute = ProductAttr {
                id: id(base + n + 0x20),
                tenant_id: key,
                product_id: id(base + product),
                attribute_id: colour,
                value_text: Some(text.into()),
            };
            tx.insert(attribute).exec().await.unwrap();
            let translation = Translation {
                id: id(base + n + 0x30),
                tenant_id: key,
                product_id: id(base + product),
                locale: "vi".into(),
                search_key: search.into(),
            };
            tx.insert(translation).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn truy_van_kho_nhat_cua_module_chay_dung_tren_ca_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();

        // Sổ cái: tổng có dấu theo bên nợ, theo tài khoản, trong khoảng ngày (CASE WHEN trong SUM).
        let signed = Expr::case_when(
            Line::SIDE.eq("debit".into()),
            Line::AMOUNT_MINOR.expr(),
            -Line::AMOUNT_MINOR.expr(),
        );
        let sums: Vec<(Uuid, i64)> = read
            .find::<Line>()
            .filter(Line::EFFECTIVE_DATE.gt(day("2026-01-01")))
            .filter(Line::EFFECTIVE_DATE.lte(day("2026-01-31")))
            .select((Line::ACCOUNT_ID, sum(signed)))
            .group_by(Line::ACCOUNT_ID)
            .all()
            .await
            .unwrap();
        assert_eq!(sums, vec![(id(0x1001), 300)], "chỉ khách A, tháng 1: 500 − 200");

        // Tồn kho: lượng đang giữ = SUM(q − f − r) theo kho, lọc IN.
        let held: Vec<(Uuid, i64)> = read
            .find::<ResLine>()
            .filter(ResLine::RESERVATION_ID.is_in([id(0x1031), id(0x1033), id(0x1035), id(0x2031)]))
            .select((
                ResLine::LEVEL_ID,
                sum(ResLine::QUANTITY.expr()
                    - ResLine::FULFILLED_QUANTITY.expr()
                    - ResLine::RELEASED_QUANTITY.expr()),
            ))
            .group_by(ResLine::LEVEL_ID)
            .order_asc(ResLine::LEVEL_ID)
            .all()
            .await
            .unwrap();
        assert_eq!(held, vec![(id(0x1040), 9), (id(0x1041), 0)]);

        // Báo cáo: gom theo (nút, ngày, tiền tệ), SUM ép BIGINT; MAX trả Option.
        let rows: Vec<(Uuid, Date, String, i64, i64)> = read
            .find::<Daily>()
            .filter(Daily::LOCAL_DAY.gte(day("2026-03-01")))
            .filter(Daily::ORG_ID.is_in([id(0x1001), id(0x1002)]))
            .select((
                Daily::ORG_ID,
                Daily::LOCAL_DAY,
                Daily::CURRENCY,
                sum(Daily::AMOUNT_MINOR),
                sum(Daily::FACT_COUNT),
            ))
            .group_by(Daily::ORG_ID)
            .group_by(Daily::LOCAL_DAY)
            .group_by(Daily::CURRENCY)
            .order_asc(Daily::LOCAL_DAY)
            .all()
            .await
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (id(0x1001), day("2026-03-01"), "VND".to_owned(), 350, 3),
                (id(0x1002), day("2026-03-02"), "USD".to_owned(), 7, 1),
            ]
        );
        let latest: Vec<(Option<Date>,)> =
            read.find::<Daily>().select((max(Daily::LOCAL_DAY),)).all().await.unwrap();
        assert_eq!(latest, vec![(Some(day("2026-03-02")),)]);
        let empty: Vec<(Option<Date>, i64)> = read
            .find::<Daily>()
            .filter(Daily::CURRENCY.eq("EUR".into()))
            .select((max(Daily::LOCAL_DAY), sum(Daily::AMOUNT_MINOR)))
            .all()
            .await
            .unwrap();
        assert_eq!(
            empty,
            vec![(None, 0)],
            "không có dòng: MAX là NULL, SUM là 0 trên cả hai database"
        );

        // Catalog: bộ lọc thuộc tính dựng động (OR) qua subquery, cộng tìm chữ có `%` `_` là chữ thường.
        let mut any = Cond::any();
        for value in ["red", "green"] {
            any = any.with(ProductAttr::VALUE_TEXT.eq(Some(value.to_owned())));
        }
        let matching = read
            .sub(ProductAttr::PRODUCT_ID)
            .filter(ProductAttr::ATTRIBUTE_ID.eq(id(0xC0)))
            .filter(any);
        let texts = read
            .sub(Translation::PRODUCT_ID)
            .filter(Translation::LOCALE.eq("vi".into()))
            .filter(Translation::SEARCH_KEY.contains_verbatim("100%_c"));
        let found: Vec<Entry> = read
            .find::<Entry>()
            .filter(Entry::PRODUCT_ID.in_sub(matching))
            .filter(Entry::PRODUCT_ID.in_sub(texts))
            .all()
            .await
            .unwrap();
        assert_eq!(
            found.iter().map(|entry| entry.product_id).collect::<Vec<_>>(),
            vec![id(0x1070)]
        );
        assert_eq!(
            read.find::<Translation>()
                .filter(Translation::SEARCH_KEY.contains_verbatim("100%x"))
                .count()
                .await
                .unwrap(),
            0
        );

        // Nối trong cùng module: bảng được nối cũng lọc theo khách.
        let joined = read
            .find::<Entry>()
            .join(Entry::PRODUCT_ID.eq_col(ProductAttr::PRODUCT_ID))
            .count()
            .await
            .unwrap();
        assert_eq!(joined, 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_va_adjust_co_can_giong_nhau_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let tx = a.db().begin_write().await.unwrap();
        let period =
            tx.find::<Period>().filter(Period::ID.eq(id(0x1020))).for_share().one().await.unwrap();
        assert!(period.is_some_and(|period| !period.closed));
        tx.lock_key("ledger.close").await.unwrap();
        let level = tx
            .find::<Level>()
            .filter(Level::ID.eq(id(0x1040)))
            .for_update()
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(level.on_hand, 5);
        let by = |delta, bounds| {
            tx.update::<Level>()
                .adjust(Level::ON_HAND, delta, bounds)
                .filter(Level::ID.eq(id(0x1040)))
        };
        assert_eq!(by(-5, Bounds::NON_NEGATIVE).exec().await.unwrap(), 1);
        assert_eq!(by(-1, Bounds::NON_NEGATIVE).exec().await.unwrap(), 0, "không đủ: 0 dòng");
        assert_eq!(by(i64::MAX, Bounds::NON_NEGATIVE).exec().await.unwrap(), 1);
        assert_eq!(
            by(1, Bounds::NON_NEGATIVE).exec().await.unwrap(),
            0,
            "MAX + 1 tràn: 0 dòng, không lỗi"
        );
        tx.commit().await.unwrap();
    })
    .await
    .unwrap();
}

/// `adjust` trên cột `i32`: cận kẹp theo dải của `i32` — cộng quá `i32::MAX` không đổi dòng nào, trên cả hai
/// database (SQLite tự lưu số 64 bit, Postgres từ chối `INTEGER` quá dải: kernel chặn trước, như nhau).
#[tokio::test]
async fn adjust_cot_i32_khong_tran_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let tx = a.db().begin_write().await.unwrap();
        let row = Counter { id: id(0x1050), tenant_id: TenantKey::new(a.id()), attempts: 0 };
        tx.insert(row).exec().await.unwrap();
        let by = |delta| {
            tx.update::<Counter>()
                .adjust(Counter::ATTEMPTS, delta, Bounds::ANY)
                .filter(Counter::ID.eq(id(0x1050)))
        };
        assert_eq!(by(1).exec().await.unwrap(), 1);
        assert_eq!(by(i64::from(i32::MAX) - 1).exec().await.unwrap(), 1);
        assert_eq!(by(1).exec().await.unwrap(), 0, "i32::MAX + 1 tràn: 0 dòng, không lỗi");
        assert_eq!(by(i64::from(i32::MIN) * 3).exec().await.unwrap(), 0, "dưới i32::MIN: 0 dòng");
        let row = tx.find::<Counter>().one().await.unwrap().unwrap();
        assert_eq!(row.attempts, i32::MAX);
        tx.commit().await.unwrap();
    })
    .await
    .unwrap();
}

/// Snapshot thấy database đúng như lúc đọc lần đầu, kể cả khi có ghi sau đó; `write_with_retry` của handle khách ghi
/// qua transaction tự mở; `ControlPlane::sweep_all_tenants` đọc mọi khách của database (lý do khai).
#[tokio::test]
async fn snapshot_ghi_chay_lai_va_moi_khach_cua_database_khac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let snapshot = a.db().begin_snapshot().await.unwrap();
        assert_eq!(snapshot.find::<Counter>().count().await.unwrap(), 0);

        for ctx in [&a, &b] {
            let db = ctx.db();
            let row =
                Counter { id: Uuid::now_v7(), tenant_id: TenantKey::new(ctx.id()), attempts: 1 };
            let row = &row;
            db.write_with_retry(move || async move {
                let tx = db.begin_write().await?;
                tx.insert(row.clone()).exec().await?;
                tx.commit().await
            })
            .await
            .unwrap();
        }
        // Snapshot vẫn thấy như cũ; đọc thường thấy dòng mới, mỗi khách phần mình.
        assert_eq!(snapshot.find::<Counter>().count().await.unwrap(), 0);
        snapshot.finish().await.unwrap();
        assert_eq!(a.db().read().find::<Counter>().count().await.unwrap(), 1);

        let control = control_plane(&database, "kernel");
        let reason = autoxide_kernel::tenancy::CrossTenant::new("kernel.test", "Test.");
        let everyone = control.sweep_all_tenants(&reason).unwrap().begin_snapshot().await.unwrap();
        assert_eq!(everyone.find::<Counter>().count().await.unwrap(), 2);
        everyone.finish().await.unwrap();
    })
    .await
    .unwrap();
}

// Cờ tính bằng `case_when` có subquery, chọn trong cùng câu với các cột (một câu cho cả trang) — và subquery của
// khách khác vẫn bị từ chối khi nằm trong cột chọn.
#[tokio::test]
async fn chon_bieu_thuc_co_subquery_trong_mot_cau() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();
        let red = read
            .sub(ProductAttr::PRODUCT_ID)
            .filter(ProductAttr::VALUE_TEXT.eq(Some("red".to_owned())));
        let flag = Expr::case_when(
            Entry::PRODUCT_ID.in_sub(red),
            Expr::value(Some("x".to_owned())),
            Expr::value(None),
        );
        let mut rows: Vec<(Uuid, Option<String>)> =
            read.find::<Entry>().select((Entry::PRODUCT_ID, flag)).all().await.unwrap();
        rows.sort();
        let base = 0x1000;
        assert_eq!(
            rows,
            vec![
                (id(base + 0x70), Some("x".to_owned())),
                (id(base + 0x71), None),
                (id(base + 0x72), Some("x".to_owned())),
            ]
        );
        let read_b = b.db().read();
        let foreign = Expr::case_when(
            Entry::PRODUCT_ID.in_sub(read_b.sub(ProductAttr::PRODUCT_ID)),
            Expr::value(1_i64),
            Expr::value(0_i64),
        );
        assert!(read.find::<Entry>().select((Entry::ID, foreign)).all().await.is_err());
    })
    .await
    .unwrap();
}

// Tìm chữ trên cột cho phép NULL (`Text`): tách riêng để file này không vượt giới hạn độ dài.
mod control_tenant;
mod frozen;
mod guard;
mod isolation;
mod latest;
mod long_in;
mod pages;
mod session;
mod text;
mod tiers;
