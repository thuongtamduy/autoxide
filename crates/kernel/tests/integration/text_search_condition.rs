//! `TextSearch::matches`: "khớp chữ tìm" thành một điều kiện, ghép vào danh sách sắp theo cột khác và vào câu đếm. Cùng
//! dòng với `TextSearch::page` ở mọi cách ghép, không bao giờ thấy dòng của khách khác, và chữ hiếm đi theo chỉ mục chữ
//! (SQLite FTS5, Postgres GIN) thay vì quét dòng của khách. Cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey};
use autoxide_kernel::migration::{Index, Migration, ModuleMigrations, Plan, Table, schema};
use autoxide_kernel::pagination::{Order, PageQuery, PageRequest};
use autoxide_kernel::search::{
    TextQuery, TextSearch, create_text_index, drop_text_index, word_key,
};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::{TestDatabase, all_tenants, register_tenant_tables};
use uuid::Uuid;

const TABLE: &str = "kernel_t_goods";

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_goods", scope = tenant, soft_delete)]
struct Goods {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    price: i64,
    search_text: String,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

/// Bảng con, để ghép `matches` với JOIN.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_goods_tag", scope = tenant)]
struct Tag {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    goods_id: Uuid,
}

const SEARCH: TextSearch<Goods> = TextSearch::new(Goods::SEARCH_TEXT, Goods::ID);

struct CreateGoods;

impl Migration for CreateGoods {
    fn name(&self) -> &'static str {
        "m0001_create_goods"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string("name"))
                .column(schema::big_integer("price"))
                .column(schema::string("search_text"))
                .column(schema::timestamp_with_time_zone_null("deleted_at"))
                .column(schema::uuid_null("deleted_by")),
        )
        .create_index(Index::new("kernel_t_goods_list_idx").on(TABLE, ["tenant_id", "id"]))
        .create_index(
            Index::new("kernel_t_goods_price_idx").on(TABLE, ["tenant_id", "price", "id"]),
        )
        .create_table(
            Table::new("kernel_t_goods_tag")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("goods_id")),
        );
        create_text_index(plan, TABLE, "search_text");
    }

    fn down(&self, plan: &mut Plan) {
        drop_text_index(plan, TABLE, "search_text");
        plan.drop_table("kernel_t_goods_tag");
        plan.drop_table(TABLE);
    }
}

async fn setup(test: &TestDatabase) -> Database {
    let database = test.connect().await.unwrap();
    Migrator::new(vec![ModuleMigrations::new("kernel_t", vec![Box::new(CreateGoods)])])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    register_tenant_tables(&[TABLE, "kernel_t_goods_tag"]);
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

/// `count` dòng: chữ "chung" ở mọi dòng, "xylanh" ở 7 dòng (hiếm: đi chỉ mục), vài dòng có "bom" cạnh "xylanh", một dòng
/// hiếm nằm trong thùng rác. Giá trùng nhau nhiều, thứ tự giá khác thứ tự ID.
async fn seed(tenant: &TenantContext, count: u128) -> Vec<Goods> {
    let rows: Vec<Goods> = (0..count)
        .map(|n| {
            let mut name = format!("Hàng chung số {n}");
            // Từ dòng 1 100: mẫu 1 000 dòng đầu không thấy, như chữ hiếm thật.
            if n >= 1_100 && n % 50 == 0 && n < 1_450 {
                name.push_str(if n % 100 == 0 { " xylanh bơm" } else { " Xylanh" });
            }
            Goods {
                id: Uuid::from_u128((tenant.id().as_uuid().as_u128() << 64) + n),
                tenant_id: TenantKey::new(tenant.id()),
                search_text: word_key(&name),
                name,
                price: i64::try_from((n * 7919) % 400).unwrap(),
                deleted_at: (n == 1_200).then(Timestamp::now),
                deleted_by: None,
            }
        })
        .collect();
    let tx = tenant.db().begin_write().await.unwrap();
    tx.insert_many(rows.clone()).exec().await.unwrap();
    let tags = rows.iter().step_by(100).map(|row| Tag {
        id: row.id,
        tenant_id: row.tenant_id,
        goods_id: row.id,
    });
    tx.insert_many(tags).exec().await.unwrap();
    tx.commit().await.unwrap();
    rows
}

/// Mọi trang của danh sách sắp theo giá, ghép lại.
async fn by_price(tenant: &TenantContext, matching: &Cond<Goods>, limit: u32) -> Vec<Uuid> {
    let read = tenant.db().read();
    let mut found = Vec::new();
    let mut cursor = None;
    loop {
        let request = PageRequest::try_from(PageQuery::new(
            Some(limit.to_string()),
            cursor,
            Some("asc".into()),
        ))
        .unwrap();
        let page = read
            .find::<Goods>()
            .filter(matching.clone())
            .page_by(Goods::PRICE, |row| row.price, Goods::ID, &request.counted())
            .await
            .unwrap();
        found.extend(page.data.iter().map(|row| row.id));
        cursor = page.pagination.next_cursor;
        if cursor.is_none() {
            return found;
        }
    }
}

fn ids<'a>(rows: impl IntoIterator<Item = &'a Goods>) -> BTreeSet<Uuid> {
    rows.into_iter().map(|row| row.id).collect()
}

#[tokio::test]
async fn cung_dong_voi_danh_sach_tim_o_moi_cach_ghep() {
    TestDatabase::run(async |test| {
        let database = setup(test).await;
        let (a, b, small) =
            (tenant(&database, 0xA), tenant(&database, 0xB), tenant(&database, 0xC));
        for (tenant, count) in [(&a, 1_500), (&b, 1_500), (&small, 120)] {
            let rows = seed(tenant, count).await;
            let read = tenant.db().read();
            for q in [
                Some("xylanh"),
                Some("  XYLANH, bơm "),
                Some("bom xy"),
                Some("chung"),
                Some("so 11"),
                Some("ylanh"),
                Some("x"),
                Some("%_"),
                Some("   "),
                None,
            ] {
                let message = format!("{:?} {q:?} ({count})", test.backend());
                let typed = q.map(str::trim).filter(|q| !q.is_empty());
                let hit = |row: &&Goods| match typed {
                    None => true,
                    Some(q) => {
                        TextQuery::parse(q).is_some_and(|q| q.rank(&row.search_text).is_some())
                    }
                };
                let live = || rows.iter().filter(|row| row.deleted_at.is_none());
                let mut expected: Vec<&Goods> = live().filter(hit).collect();
                expected.sort_by_key(|row| (row.price, row.id));
                let matching = SEARCH.matches(&read, q).await.unwrap();

                // Danh sách sắp theo giá, từng trang; và câu đếm.
                let listed = by_price(tenant, &matching, 200).await;
                assert_eq!(
                    listed,
                    expected.iter().map(|row| row.id).collect::<Vec<_>>(),
                    "{message}"
                );
                let counted = read.find::<Goods>().filter(matching.clone()).count().await.unwrap();
                assert_eq!(counted, i64::try_from(expected.len()).unwrap(), "{message}");

                // Ghép với điều kiện khác, trước hay sau, và hai điều kiện tìm.
                let cheap = || Goods::PRICE.lt(200);
                let grouped = Cond::all().with(cheap()).with(matching.clone());
                let chained =
                    read.find::<Goods>().filter(cheap()).filter(matching.clone()).all().await;
                let twice = read
                    .find::<Goods>()
                    .filter(matching.clone())
                    .filter(SEARCH.matches(&read, Some("so")).await.unwrap())
                    .filter(grouped);
                let wanted = ids(live().filter(hit).filter(|row| row.price < 200));
                assert_eq!(ids(&chained.unwrap()), wanted, "{message}");
                assert_eq!(ids(&twice.all().await.unwrap()), wanted, "{message}");

                // OR và phủ định: không được thu hẹp theo dòng khớp.
                let either = Cond::any().with(Goods::PRICE.eq(3)).with(matching.clone());
                let either = read.find::<Goods>().filter(either).all().await.unwrap();
                let wanted = ids(live().filter(|row| row.price == 3 || hit(row)));
                assert_eq!(ids(&either), wanted, "{message}");
                let others = read.find::<Goods>().filter(!matching.clone()).all().await.unwrap();
                assert_eq!(ids(&others), ids(live().filter(|row| !hit(row))), "{message}");
                let negated = !Cond::all().with(matching.clone());
                let negated = read.find::<Goods>().filter(negated).all().await.unwrap();
                assert_eq!(ids(&negated), ids(&others), "{message}");

                // Thùng rác, JOIN, câu con.
                let every = read.find::<Goods>().with_deleted().filter(matching.clone());
                assert_eq!(
                    ids(&every.all().await.unwrap()),
                    ids(rows.iter().filter(hit)),
                    "{message}"
                );
                let tagged = read
                    .find::<Goods>()
                    .filter(matching.clone())
                    .join::<Tag>(Goods::ID.eq_col(Tag::GOODS_ID));
                let numbered = |row: &&Goods| (row.id.as_u128() as u64).is_multiple_of(100);
                let wanted = ids(live().filter(hit).filter(numbered));
                assert_eq!(ids(&tagged.all().await.unwrap()), wanted, "{message}");
                let sub = read.sub(Goods::ID).filter(matching.clone());
                let through = read.find::<Tag>().filter(Tag::GOODS_ID.in_sub(sub));
                let through: BTreeSet<Uuid> =
                    through.all().await.unwrap().into_iter().map(|tag| tag.goods_id).collect();
                assert_eq!(through, wanted, "{message}");

                // Câu lặp nhiều nhánh: mỗi giá một dòng, dòng có ID lớn nhất.
                let newest = read.find::<Goods>().filter(matching.clone());
                let newest = newest.newest_per(Goods::PRICE, 0..400, Goods::ID).await.unwrap();
                let wanted: std::collections::BTreeMap<i64, Uuid> =
                    expected.iter().map(|row| (row.price, row.id)).collect();
                assert_eq!(ids(&newest), wanted.into_values().collect(), "{message}");

                // Trong transaction ghi: đọc khoá dòng, và điều kiện lấy từ handle đọc dùng lại được; `matches` trên
                // chính transaction cũng cho cùng dòng.
                let tx = tenant.db().begin_write().await.unwrap();
                let locked = tx.find::<Goods>().filter(matching.clone()).for_update();
                assert_eq!(locked.all().await.unwrap().len(), expected.len(), "{message}");
                let inside = SEARCH.matches(&tx, q).await.unwrap();
                let inside = tx.find::<Goods>().filter(inside).count().await.unwrap();
                assert_eq!(inside, i64::try_from(expected.len()).unwrap(), "{message}");
                let touched = tx.update::<Goods>().set(Goods::PRICE, 1).filter(matching);
                assert_eq!(
                    touched.exec().await.unwrap(),
                    u64::try_from(expected.len()).unwrap(),
                    "{message}"
                );
                tx.rollback().await.unwrap();
            }
        }

        // Điều kiện lấy từ handle của A (chữ hiếm: mang dòng khớp của chỉ mục chung mọi khách) dùng nhầm trên handle của
        // B: chỉ dòng của B.
        let from_a = SEARCH.matches(&a.db().read(), Some("xylanh")).await.unwrap();
        let of_b = b.db().read().find::<Goods>().filter(from_a.clone()).all().await.unwrap();
        assert_eq!(of_b.len(), 6);
        assert!(of_b.iter().all(|row| row.tenant_id == TenantKey::new(b.id())));
        // Handle mọi khách: dòng của cả hai.
        let everyone = all_tenants(&database);
        let read = everyone.read();
        let matching = SEARCH.matches(&read, Some("xylanh")).await.unwrap();
        assert_eq!(read.find::<Goods>().filter(matching).count().await.unwrap(), 12);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chu_hiem_di_theo_chi_muc_chu_chu_pho_bien_di_theo_index_sap() {
    TestDatabase::run(async |test| {
        let database = setup(test).await;
        let a = tenant(&database, 0xA);
        // Hai khách cùng lớn: bảng đủ dòng để Postgres thấy index đáng hơn quét.
        seed(&a, 6_000).await;
        seed(&tenant(&database, 0xB), 6_000).await;
        let everyone = all_tenants(&database);
        if test.backend() == DatabaseBackend::Postgres {
            let tx = everyone.begin_write().await.unwrap();
            tx.sql("ANALYZE kernel_t_goods").execute().await.unwrap();
            tx.commit().await.unwrap();
        }
        let read = a.db().read();
        let request = PageRequest::first(20, Order::Asc);
        for (q, rare) in [("xylanh", true), ("xylanh bom", true), ("chung", false)] {
            let list = async {
                let matching = SEARCH.matches(&read, Some(q)).await.unwrap();
                let select = read.find::<Goods>().filter(matching);
                select.page_by(Goods::PRICE, |row| row.price, Goods::ID, &request).await.unwrap()
            };
            let (page, statements) = test.statements(list).await;
            assert_eq!(
                page.data.len(),
                if q == "xylanh bom" {
                    3
                } else if rare {
                    6
                } else {
                    20
                }
            );
            let sql =
                statements.iter().find(|sql| sql.contains("ORDER BY") && sql.contains("price"));
            let plan = plan(&everyone, test.backend(), a.id().as_uuid(), q, sql.unwrap()).await;
            let message = format!("{:?} {q}: {plan:#?}", test.backend());
            assert_eq!(uses_text_index(&plan), rare, "{message}");
            assert!(reads_no_whole_table(&plan), "{message}");
            // Chữ phổ biến: đi thẳng index sắp theo giá, dừng khi đủ trang, không sắp lại.
            let sorted =
                plan.iter().any(|line| line.contains("TEMP B-TREE") || line.contains("Sort"));
            assert_eq!(sorted, rare, "{message}");
            assert_eq!(
                plan.iter().any(|line| line.contains("kernel_t_goods_price_idx")),
                !rare,
                "{message}"
            );
        }

        // Câu đếm của chữ hiếm cũng đi theo chỉ mục chữ.
        let count = async {
            let matching = SEARCH.matches(&read, Some("xylanh")).await.unwrap();
            read.find::<Goods>().filter(matching).count().await.unwrap()
        };
        let (count, statements) = test.statements(count).await;
        assert_eq!(count, 6);
        let sql = statements.last().unwrap();
        let plan = plan(&everyone, test.backend(), a.id().as_uuid(), "xylanh", sql).await;
        let message = format!("{:?} đếm: {plan:#?}", test.backend());
        assert!(uses_text_index(&plan) && reads_no_whole_table(&plan), "{message}");
    })
    .await
    .unwrap();
}

fn uses_text_index(plan: &[String]) -> bool {
    plan.iter().any(|line| {
        line.contains("kernel_t_goods_search_text_text") || line.contains("VIRTUAL TABLE")
    })
}

fn reads_no_whole_table(plan: &[String]) -> bool {
    plan.iter().all(|line| {
        line.trim() != "SCAN kernel_t_goods" && !line.contains("Seq Scan on kernel_t_goods")
    })
}

/// Kế hoạch của câu `sql` (như kernel gửi, tham số là `?` / `$n`). SQLite: `EXPLAIN QUERY PLAN`, tham số để trống.
/// Postgres: `EXPLAIN` sau khi điền tham số (khách `tenant`, các từ của `q` theo thứ tự).
async fn plan(
    database: &autoxide_kernel::db::AllTenants<'_>,
    backend: DatabaseBackend,
    tenant: Uuid,
    q: &str,
    sql: &str,
) -> Vec<String> {
    if backend == DatabaseBackend::Sqlite {
        let read = database.read();
        let rows = read.sql(&format!("EXPLAIN QUERY PLAN {sql}"));
        let rows = rows.all::<(i64, i64, i64, String)>().await.unwrap();
        return rows.into_iter().map(|(_, _, _, detail)| detail).collect();
    }
    let mut words = q.split_whitespace();
    let mut inlined = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        let value = if inlined.ends_with("LIMIT ") {
            "21".to_owned()
        } else if inlined.ends_with("COUNT(*), ") {
            "0".to_owned()
        } else if inlined.ends_with("tenant_id\" = ") {
            format!("'{tenant}'::uuid")
        } else if inlined.ends_with("LIKE ") {
            format!("'% {}%'", words.next().unwrap())
        } else {
            panic!("tham số lạ trong {sql}");
        };
        inlined.push_str(&value);
        rest = &rest[at + 1 + digits..];
    }
    inlined.push_str(rest);
    let read = database.read();
    let rows = read.sql(&format!("EXPLAIN {inlined}"));
    rows.all::<(String,)>().await.unwrap().into_iter().map(|(line,)| line).collect()
}
