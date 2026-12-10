//! `search::TextSearch`: tìm toàn văn trong danh sách của module — theo từ / đầu từ, không dấu, xếp theo tầng khớp,
//! trang keyset; cùng kết quả trên SQLite và Postgres; chỉ mục "chứa" dùng chung mọi khách nhưng không bao giờ trả
//! dòng của khách khác.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::migration::{Index, Migration, ModuleMigrations, Plan, Table, schema};
use autoxide_kernel::pagination::{Order, PageQuery, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::search::{
    TextQuery, TextSearch, create_text_index, drop_text_index, word_key,
};
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::{TestDatabase, register_tenant_tables};
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_words", scope = tenant)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    search_text: String,
}

const SEARCH: TextSearch<Item> = TextSearch::new(Item::SEARCH_TEXT, Item::ID);

struct CreateWords;

impl Migration for CreateWords {
    fn name(&self) -> &'static str {
        "m0001_create_words"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_t_words")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string("name"))
                .column(schema::string("search_text")),
        )
        .create_index(
            Index::new("kernel_t_words_list_idx").on("kernel_t_words", ["tenant_id", "id"]),
        );
        create_text_index(plan, "kernel_t_words", "search_text");
    }

    fn down(&self, plan: &mut Plan) {
        drop_text_index(plan, "kernel_t_words", "search_text");
        plan.drop_table("kernel_t_words");
    }
}

async fn setup(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    Migrator::new(vec![ModuleMigrations::new("kernel_t", vec![Box::new(CreateWords)])])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    register_tenant_tables(&["kernel_t_words"]);
    database
}

fn tenant(database: &Database, n: u128) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::from_u128(n)),
        format!("t{n}"),
        format!("T{n}"),
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

// Ghi `names` cho khách, ID tăng dần theo `first` (UUID nhỏ dần thứ tự: dòng đầu có ID nhỏ nhất).
async fn seed(tenant: &TenantContext, first: u128, names: &[String]) {
    let tx = tenant.db().begin_write().await.unwrap();
    for chunk in names.chunks(500).enumerate() {
        let (offset, chunk) = chunk;
        tx.insert_many(chunk.iter().enumerate().map(|(n, name)| Item {
            id: Uuid::from_u128(first + (offset * 500 + n) as u128),
            tenant_id: TenantKey::new(tenant.id()),
            name: name.clone(),
            search_text: word_key(name),
        }))
        .exec()
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

async fn search(
    tenant: &TenantContext,
    text: &str,
    request: &PageRequest,
) -> (Vec<String>, Option<String>) {
    let read = tenant.db().read();
    let page = SEARCH.page(read.find::<Item>(), Some(text), request).await.unwrap();
    (page.data.into_iter().map(|item| item.name).collect(), page.pagination.next_cursor)
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[tokio::test]
async fn tim_theo_tu_khong_dau_xep_tang_va_chia_trang() {
    TestDatabase::run(async |test| {
        let database = setup(test).await;
        let a = tenant(&database, 0xA);
        seed(
            &a,
            1,
            &names(&[
                "Nhà hàng Đà Lạt",
                "Đà Nẵng — Lạt",
                "Lattice Đàn",
                "Cà phê Đà Lạtxx",
                "Salad",
                "an.nguyen@example.com Nguyễn Văn An",
                "50%_off \\ sale",
            ]),
        )
        .await;
        let first = PageRequest::first(20, Order::Asc);
        // Tầng 0: cụm nguyên từ; tầng 1: cụm, từ cuối là đầu từ; tầng 2: đủ từ, thứ tự bất kỳ. Trong tầng: theo ID.
        let expected =
            names(&["Nhà hàng Đà Lạt", "Cà phê Đà Lạtxx", "Đà Nẵng — Lạt", "Lattice Đàn"]);
        assert_eq!(search(&a, "da lat", &first).await.0, expected);
        assert_eq!(
            search(&a, "  ĐÀ   LẠT ", &first).await.0,
            expected,
            "hoa thường, dấu, khoảng trắng"
        );
        assert_eq!(search(&a, "Đà-Lạt", &first).await.0, expected, "dấu câu tách từ như khi lưu");
        // Giữa từ không khớp; thiếu một từ không khớp.
        assert!(search(&a, "at", &first).await.0.is_empty());
        assert!(search(&a, "da lat zzz", &first).await.0.is_empty());
        // Email: tìm theo phần đầu của từng đoạn.
        assert_eq!(
            search(&a, "nguyen@exa", &first).await.0,
            names(&["an.nguyen@example.com Nguyễn Văn An"])
        );
        assert_eq!(search(&a, "50%", &first).await.0, names(&["50%_off \\ sale"]));
        // Chỉ chữ và số thành từ: `%`, `_`, `\\` không bao giờ tới mẫu `LIKE`.
        assert_eq!(TextQuery::parse("%_\\ "), None);
        assert!(search(&a, "%_", &first).await.0.is_empty(), "không có từ nào: không khớp gì");
        // Không có chữ tìm (trống, chỉ khoảng trắng): danh sách thường.
        let all = SEARCH.page(a.db().read().find::<Item>(), Some("  "), &first).await.unwrap();
        assert_eq!(all.data.len(), 7);

        // Từng trang một dòng: con trỏ đi qua các tầng, không lặp, không sót.
        let mut seen = Vec::new();
        let mut request = PageRequest::first(1, Order::Asc);
        loop {
            let (page, next) = search(&a, "da lat", &request).await;
            seen.extend(page);
            let Some(cursor) = next else { break };
            request = PageRequest::try_from(PageQuery::new(
                Some("1".into()),
                Some(cursor),
                Some("asc".into()),
            ))
            .unwrap();
        }
        assert_eq!(seen, expected);

        // Giảm dần: thứ tự tầng giữ nguyên, trong tầng ID giảm dần.
        let desc = search(&a, "da lat", &PageRequest::first(20, Order::Desc)).await.0;
        assert_eq!(
            desc,
            names(&["Nhà hàng Đà Lạt", "Cà phê Đà Lạtxx", "Lattice Đàn", "Đà Nẵng — Lạt"])
        );

        // Tổng số dòng khớp (`count=true`).
        let read = a.db().read();
        let counted = SEARCH
            .page(read.find::<Item>(), Some("da lat"), &PageRequest::first(1, Order::Asc).counted())
            .await
            .unwrap();
        assert_eq!(counted.pagination.total, Some(4));
        // Bộ lọc khác của câu vẫn áp.
        let filtered = SEARCH
            .page(
                read.find::<Item>().filter(Item::NAME.ne("Salad".to_owned())),
                Some("salad"),
                &first,
            )
            .await
            .unwrap();
        assert!(filtered.data.is_empty());
    })
    .await
    .unwrap();
}

// Hai khách trùng từ khoá, cả khi chỉ mục được chọn (khách đủ lớn, chữ hiếm) lẫn khi không: không bao giờ thấy dòng
// của khách kia. Chỉ mục dùng chung mọi khách nên dòng của B nằm trong nó.
#[tokio::test]
async fn khong_tra_dong_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let database = setup(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let mut filler: Vec<String> = (0..1500).map(|n| format!("hàng {n}")).collect();
        filler[700] = "Xylanh Đà Lạt A".to_owned();
        seed(&a, 1, &filler).await;
        let mut other: Vec<String> = (0..1500).map(|n| format!("khác {n}")).collect();
        other[10] = "Xylanh Đà Lạt B".to_owned();
        other[20] = "Chỉ khách B có".to_owned();
        seed(&b, 100_000, &other).await;
        let first = PageRequest::first(20, Order::Asc);
        for (text, from_a, from_b) in [
            ("xylanh", "Xylanh Đà Lạt A", "Xylanh Đà Lạt B"),
            ("xylanh da lat", "Xylanh Đà Lạt A", "Xylanh Đà Lạt B"),
        ] {
            assert_eq!(search(&a, text, &first).await.0, names(&[from_a]), "{text}");
            assert_eq!(search(&b, text, &first).await.0, names(&[from_b]), "{text}");
        }
        assert!(search(&a, "chi khach", &first).await.0.is_empty());
        // Chữ phổ biến ở A (đường thường, không qua chỉ mục): vẫn chỉ dòng của A.
        let (common, _) = search(&a, "hang", &first).await;
        assert_eq!(common.len(), 20);
        assert!(common.iter().all(|name| name.starts_with("hàng")));
        // Khách nhỏ (dưới mẫu 1000 dòng) không có dòng nào khớp chữ chỉ khách lớn có.
        let c = tenant(&database, 0xC);
        seed(&c, 900_000, &names(&["Đà Lạt C"])).await;
        assert_eq!(search(&c, "xylanh", &first).await.0, Vec::<String>::new());
        assert_eq!(search(&c, "da lat", &first).await.0, names(&["Đà Lạt C"]));
    })
    .await
    .unwrap();
}

/// Đo tìm toàn văn trên 50 000 dòng của một khách (chạy tay: `cargo test -p autoxide-kernel --test integration
/// do_tim_toan_van_50k -- --ignored --nocapture`, thêm `TEST_DATABASE_URL` để đo Postgres). So với quét `LIKE` cùng
/// điều kiện (không chỉ mục).
#[tokio::test]
#[ignore = "đo hiệu năng, chạy tay"]
async fn do_tim_toan_van_50k() {
    TestDatabase::run(async |test| {
        let database = setup(test).await;
        let a = tenant(&database, 0xA);
        let mut seed_value = 42u64;
        let mut next = move || {
            seed_value = seed_value
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed_value >> 33
        };
        const FIRST: [&str; 12] = [
            "Nguyễn", "Trần", "Lê", "Phạm", "Hoàng", "Huỳnh", "Phan", "Vũ", "Võ", "Đặng", "Bùi",
            "Đỗ",
        ];
        const LAST: [&str; 12] = [
            "An", "Bình", "Chi", "Dũng", "Giang", "Hà", "Hải", "Hạnh", "Khoa", "Lan", "Linh",
            "Minh",
        ];
        let mut rows: Vec<String> = (0..50_000)
            .map(|n| {
                let first = FIRST[usize::try_from(next()).unwrap() % FIRST.len()];
                let middle = LAST[usize::try_from(next()).unwrap() % LAST.len()];
                let last = LAST[usize::try_from(next()).unwrap() % LAST.len()];
                format!("user{n}@example.com {first} {middle} {last}")
            })
            .collect();
        rows[33_333] = "xylanh@example.com Xylanh Hiếm".to_owned();
        let started = std::time::Instant::now();
        seed(&a, 1, &rows).await;
        println!("nạp 50k: {:?}", started.elapsed());
        {
            use sea_orm::ConnectionTrait as _;
            let connection = a.database().write();
            let sql = match connection.get_database_backend() {
                sea_orm::DbBackend::Postgres => "VACUUM ANALYZE kernel_t_words",
                _ => "ANALYZE",
            };
            connection.execute_unprepared(sql).await.unwrap();
        }
        let request = PageRequest::first(20, Order::Desc);
        let read = a.db().read();
        for text in ["xylanh", "user33333", "nguyen an", "linh", "zzzqqq"] {
            let mut indexed = Vec::new();
            let mut scanned = Vec::new();
            let mut found = 0;
            for round in 0..11 {
                let started = std::time::Instant::now();
                let page = SEARCH.page(read.find::<Item>(), Some(text), &request).await.unwrap();
                if round > 5 {
                    indexed.push(started.elapsed());
                }
                found = page.data.len();
                // Cùng điều kiện "có từ" mà không qua chỉ mục, không xếp tầng: quét như cách cũ.
                let mut select = read.find::<Item>();
                for word in text.split_whitespace() {
                    select =
                        select.filter(Item::SEARCH_TEXT.contains_verbatim(&format!(" {word}")));
                }
                let started = std::time::Instant::now();
                select.page(Item::ID, &request).await.unwrap();
                if round > 5 {
                    scanned.push(started.elapsed());
                }
            }
            indexed.sort();
            scanned.sort();
            println!(
                "{text:>12}: {found:>2} kết quả, TextSearch trung vị {:?}, quét LIKE trung vị {:?}",
                indexed[2], scanned[2]
            );
        }
    })
    .await
    .unwrap();
}
