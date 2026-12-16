//! Tìm chữ không phân biệt hoa thường với chữ có dấu: cột lưu `search::fold` (Rust tính lúc ghi) + `contains_verbatim` /
//! `starts_with_verbatim` với chữ tìm cũng `fold` — cùng kết quả trên SQLite và Postgres, bất kể `LOWER` của database
//! (SQLite chỉ hạ ASCII, Postgres theo locale).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::search::fold;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_title", scope = tenant)]
struct Title {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    text: String,
    text_folded: String,
}

fn title(tenant: &TenantContext, id: u128, text: &str) -> Title {
    Title {
        id: Uuid::from_u128(id),
        tenant_id: TenantKey::new(tenant.id()),
        text: text.to_owned(),
        text_folded: fold(text),
    }
}

async fn database(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&["kernel_t_title"]);
    let tx = all_tenants(&database).begin_write().await.unwrap();
    tx.sql(
        "CREATE TABLE kernel_t_title (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, text text NOT NULL, \
         text_folded text NOT NULL)",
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
        format!("T{n}"),
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

// Cách tìm mọi module dùng: bỏ dấu, hạ chữ trong Rust rồi so nguyên văn với cột đã fold.
fn contains(text: &str) -> Cond<Title> {
    Title::TEXT_FOLDED.contains_verbatim(&fold(text))
}

fn starts_with(text: &str) -> Cond<Title> {
    Title::TEXT_FOLDED.starts_with_verbatim(&fold(text))
}

#[tokio::test]
async fn tim_khong_phan_biet_hoa_thuong_voi_chu_co_dau_cung_ket_qua_hai_database() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = tenant(&database, 0xA);
        let titles = ["Ưu đãi tháng 12", "Đã giao hàng", "Sale 50% OFF", "a_b"];
        let tx = tenant.db().begin_write().await.unwrap();
        tx.insert_many(
            titles.iter().enumerate().map(|(n, text)| title(&tenant, n as u128 + 1, text)),
        )
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let read = tenant.db().read();
        let found = async |condition: Cond<Title>| -> Vec<String> {
            let mut texts: Vec<String> = read
                .find::<Title>()
                .filter(condition)
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|t| t.text)
                .collect();
            texts.sort();
            texts
        };
        let uu = vec!["Ưu đãi tháng 12".to_owned()];
        let da = vec!["Đã giao hàng".to_owned()];
        let both = vec!["Đã giao hàng".to_owned(), "Ưu đãi tháng 12".to_owned()];

        // Mọi cách viết hoa thường của chữ có dấu cho cùng kết quả trên cả hai database (trước đây `ưu` không ra
        // `Ưu đãi` trên SQLite).
        for typed in ["Ưu", "ưu", "ƯU", "uu", "UU"] {
            assert_eq!(found(contains(typed)).await, uu, "contains {typed}");
            assert_eq!(found(starts_with(typed)).await, uu, "starts_with {typed}");
        }
        for typed in ["Đã", "đã", "ĐÃ", "da"] {
            assert_eq!(found(contains(typed)).await, both, "contains {typed}");
            assert_eq!(found(starts_with(typed)).await, da, "starts_with {typed}");
        }
        assert_eq!(found(contains("ƯU ĐÃI")).await, uu);
        assert_eq!(found(contains("Ưu ĐÃi")).await, uu);
        assert_eq!(found(contains("THÁNG 12")).await, uu);
        assert_eq!(found(contains("thang")).await, uu);
        assert_eq!(found(contains("sale 50% off")).await, vec!["Sale 50% OFF"]);
        assert_eq!(found(starts_with("SALE")).await, vec!["Sale 50% OFF"]);
        // Giữa từ không phải đầu chuỗi.
        assert!(found(starts_with("giao")).await.is_empty());
        // Ký tự đại diện trong mẫu là ký tự thường.
        assert_eq!(found(contains("0%")).await, vec!["Sale 50% OFF"]);
        assert_eq!(found(contains("_")).await, vec!["a_b"]);
        assert!(found(starts_with("A%")).await.is_empty());
        assert!(found(contains("%%")).await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tim_co_dau_khong_lo_dong_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        // Hai khách có dòng giống hệt.
        for (owner, base) in [(&a, 0xA0_u128), (&b, 0xB0)] {
            let tx = owner.db().begin_write().await.unwrap();
            tx.insert_many(
                ["Ưu đãi", "Đã giao", "Khác"]
                    .iter()
                    .enumerate()
                    .map(|(n, text)| title(owner, base + n as u128, text)),
            )
            .exec()
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let ids = async |owner: &TenantContext, condition: Cond<Title>| -> Vec<u128> {
            let mut ids: Vec<u128> = owner
                .db()
                .read()
                .find::<Title>()
                .filter(condition)
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|t| t.id.as_u128())
                .collect();
            ids.sort_unstable();
            ids
        };
        // Điều kiện nhiều vế của `contains_verbatim` được đặt trong ngoặc: ghép với `all` / `any` / `!` không mở ra
        // dòng của khách khác.
        assert_eq!(ids(&a, contains("ưu")).await, vec![0xA0]);
        let all = Cond::all().with(contains("ƯU")).with(contains("đãi"));
        assert_eq!(ids(&a, all).await, vec![0xA0]);
        let any = Cond::any().with(contains("Ưu")).with(starts_with("đã"));
        assert_eq!(ids(&a, any).await, vec![0xA0, 0xA1]);
        assert_eq!(ids(&a, !contains("ưu")).await, vec![0xA1, 0xA2]);
        assert_eq!(ids(&b, !contains("ưu")).await, vec![0xB1, 0xB2]);
        assert_eq!(a.db().read().find::<Title>().filter(contains("uu")).count().await.unwrap(), 1);

        // Xoá theo điều kiện tìm chỉ đụng dòng của khách mình.
        let tx = a.db().begin_write().await.unwrap();
        let deleted = tx.delete::<Title>().filter(contains("ưu")).exec().await.unwrap();
        assert_eq!(deleted, 1);
        let deleted = tx.delete::<Title>().filter(!starts_with("ĐÃ")).exec().await.unwrap();
        assert_eq!(deleted, 1);
        tx.commit().await.unwrap();
        assert_eq!(ids(&a, Cond::all()).await, vec![0xA1]);
        assert_eq!(ids(&b, Cond::all()).await, vec![0xB0, 0xB1, 0xB2]);
    })
    .await
    .unwrap();
}
