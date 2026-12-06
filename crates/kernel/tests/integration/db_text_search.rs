//! `Col::contains` / `starts_with` (không phân biệt hoa thường) với chữ có dấu: SQLite (`LOWER` chỉ hạ ASCII) không
//! được tệ hơn `LIKE` trần trước đây — gõ đúng hoa thường của chữ có dấu thì khớp; Postgres bỏ qua hoa thường mọi chữ.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{
    Cond, Queries as _, Record, TenantKey, all_tenants_for_tests, register_tenant_tables_for_tests,
};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_title", scope = tenant)]
struct Title {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    text: String,
}

#[tokio::test]
async fn tim_khong_phan_biet_hoa_thuong_voi_chu_co_dau() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        register_tenant_tables_for_tests(&["kernel_t_title"]);
        let tx = all_tenants_for_tests(&database).begin_write().await.unwrap();
        tx.sql("CREATE TABLE kernel_t_title (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, text text NOT NULL)")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let tenant = TenantContext::new(
            TenantId::from_uuid(Uuid::from_u128(0xA)),
            "a".to_owned(),
            "A".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let titles = ["Ưu đãi tháng 12", "Đã giao hàng", "Sale 50% OFF", "a_b"];
        let tx = tenant.db().begin_write().await.unwrap();
        tx.insert_many(titles.iter().enumerate().map(|(n, text)| Title {
            id: Uuid::from_u128(n as u128 + 1),
            tenant_id: TenantKey::new(tenant.id()),
            text: (*text).into(),
        }))
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        // `LOWER` hạ chữ ngoài ASCII không: SQLite không; Postgres tuỳ locale (`C`: không, UTF-8: có). Hỏi chính
        // database thay vì đoán theo loại.
        let folds: Vec<(String,)> =
            all_tenants_for_tests(&database).read().sql("SELECT LOWER('Ư') AS folded").all().await.unwrap();
        let unicode = folds[0].0 == "ư";
        if !test.url().starts_with("postgres") {
            assert!(!unicode, "SQLite's LOWER folds only ASCII");
        }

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

        // Gõ đúng hoa thường của chữ có dấu: khớp trên cả hai database (trước sửa, SQLite không khớp).
        assert_eq!(found(Title::TEXT.contains("Ưu")).await, uu);
        assert_eq!(found(Title::TEXT.starts_with("Ưu")).await, uu);
        assert_eq!(found(Title::TEXT.starts_with("Đã")).await, da);
        // `đã` (chữ thường) trong "Ưu đãi" khớp với mẫu hạ hết trên cả hai.
        assert_eq!(found(Title::TEXT.contains("Đã")).await, both);
        assert_eq!(found(Title::TEXT.contains("tháng")).await, uu);
        // Chữ ASCII trong mẫu bỏ qua hoa thường ở cả hai, kể cả lẫn với chữ có dấu.
        assert_eq!(found(Title::TEXT.contains("ƯU ĐÃI")).await.len(), usize::from(unicode));
        assert_eq!(found(Title::TEXT.contains("ƯU")).await, uu);
        assert_eq!(found(Title::TEXT.contains("Ưu ĐÃi")).await.len(), usize::from(unicode));
        assert_eq!(found(Title::TEXT.contains("THÁNG 12")).await, uu);
        assert_eq!(found(Title::TEXT.contains("sale 50% off")).await, vec!["Sale 50% OFF"]);
        assert_eq!(found(Title::TEXT.starts_with("SALE")).await, vec!["Sale 50% OFF"]);
        // Chữ có dấu khác hoa thường: Postgres khớp (LOWER hạ mọi chữ), SQLite không (LOWER chỉ hạ ASCII).
        let other_case = if unicode { uu.clone() } else { Vec::new() };
        assert_eq!(found(Title::TEXT.contains("ưu")).await, other_case);
        assert_eq!(found(Title::TEXT.starts_with("ưu")).await, other_case);
        // "Đã giao" chỉ khớp `ĐÃ`/`đã` trên Postgres; "Ưu đãi" (đã viết thường) khớp ở cả hai.
        let other_case = if unicode { both.clone() } else { uu.clone() };
        assert_eq!(found(Title::TEXT.contains("ĐÃ")).await, other_case);
        assert_eq!(found(Title::TEXT.contains("đã")).await, other_case);
        assert_eq!(found(Title::TEXT.starts_with("đã")).await, if unicode { da.clone() } else { Vec::new() });
        // Ký tự đại diện trong mẫu là ký tự thường.
        assert_eq!(found(Title::TEXT.contains("0%")).await, vec!["Sale 50% OFF"]);
        assert_eq!(found(Title::TEXT.contains("_")).await, vec!["a_b"]);
        assert!(found(Title::TEXT.starts_with("A%")).await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tim_co_dau_khong_lo_dong_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        register_tenant_tables_for_tests(&["kernel_t_title"]);
        let tx = all_tenants_for_tests(&database).begin_write().await.unwrap();
        tx.sql("CREATE TABLE kernel_t_title (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, text text NOT NULL)")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let tenant = |n: u128| {
            TenantContext::new(
                TenantId::from_uuid(Uuid::from_u128(n)),
                format!("t{n}"),
                format!("T{n}"),
                TenantStatus::Active,
                MAIN_PLACEMENT,
                database.clone(),
            )
        };
        let (a, b) = (tenant(0xA), tenant(0xB));
        // Hai khách có dòng giống hệt.
        for (owner, base) in [(&a, 0xA0_u128), (&b, 0xB0)] {
            let tx = owner.db().begin_write().await.unwrap();
            tx.insert_many(["Ưu đãi", "Đã giao", "Khác"].iter().enumerate().map(|(n, text)| Title {
                id: Uuid::from_u128(base + n as u128),
                tenant_id: TenantKey::new(owner.id()),
                text: (*text).into(),
            }))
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
        // Điều kiện OR bên trong `contains` được đặt trong ngoặc: ghép với `all` / `any` / `!` không mở ra dòng của
        // khách khác.
        assert_eq!(ids(&a, Title::TEXT.contains("Ưu")).await, vec![0xA0]);
        let all = Cond::all().with(Title::TEXT.contains("Ưu")).with(Title::TEXT.contains("đãi"));
        assert_eq!(ids(&a, all).await, vec![0xA0]);
        let any = Cond::any().with(Title::TEXT.contains("Ưu")).with(Title::TEXT.starts_with("Đã"));
        assert_eq!(ids(&a, any).await, vec![0xA0, 0xA1]);
        assert_eq!(ids(&a, !Title::TEXT.contains("Ưu")).await, vec![0xA1, 0xA2]);
        assert_eq!(ids(&b, !Title::TEXT.contains("Ưu")).await, vec![0xB1, 0xB2]);
        assert_eq!(a.db().read().find::<Title>().filter(Title::TEXT.contains("Ưu")).count().await.unwrap(), 1);

        // Xoá theo `contains` chỉ đụng dòng của khách mình.
        let tx = a.db().begin_write().await.unwrap();
        let deleted = tx.delete::<Title>().filter(Title::TEXT.contains("Ưu")).exec().await.unwrap();
        assert_eq!(deleted, 1);
        let deleted = tx.delete::<Title>().filter(!Title::TEXT.starts_with("Đã")).exec().await.unwrap();
        assert_eq!(deleted, 1);
        tx.commit().await.unwrap();
        assert_eq!(ids(&a, Cond::all()).await, vec![0xA1]);
        assert_eq!(ids(&b, Cond::all()).await, vec![0xB0, 0xB1, 0xB2]);
    })
    .await
    .unwrap();
}
