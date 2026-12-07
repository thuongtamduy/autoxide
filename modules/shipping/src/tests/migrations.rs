//! Migration `m0007_carrier_environment`: cột `sandbox` (bool) ↔ cột `environment`, dữ liệu cũ chuyển đúng ở
//! cả hai chiều, trên database test đang chọn (gate chạy cả SQLite và Postgres).

use super::*;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::all_tenants;

const INSERT_OLD: &str = "INSERT INTO shipping_carrier_accounts \
    (id, tenant_id, org_id, carrier_code, name, credentials_sealed, webhook_token_hash, settings, \
     sandbox, active, check_status, created_at, updated_at) \
    VALUES (:id, :owner, :org, 'ghn', :name, 'sealed', :hash, '{}', :sandbox, TRUE, 'never', :at, :at)";

async fn insert_old(app: &autoxide_testkit::TestApp, name: &str, sandbox: bool) {
    let transaction = all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .sql(INSERT_OLD)
        .bind("id", Uuid::now_v7())
        .bind("owner", Uuid::from_u128(0xA1))
        .bind("org", Uuid::from_u128(0xB1))
        .bind("name", name.to_owned())
        .bind("hash", format!("hash-{name}"))
        .bind("sandbox", sandbox)
        .bind("at", Timestamp::now())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn column_of(app: &autoxide_testkit::TestApp, column: &str) -> Vec<(String, String)> {
    let sql = format!(
        "SELECT name, CAST({column} AS VARCHAR(16)) AS value FROM shipping_carrier_accounts ORDER BY name"
    );
    let transaction = all_tenants(app.database()).begin_write().await.unwrap();
    let rows: Vec<(String, String)> = transaction.sql(&sql).all().await.unwrap();
    transaction.rollback().await.unwrap();
    rows
}

#[tokio::test]
async fn tai_khoan_cu_chuyen_dung_sandbox_sang_environment_va_nguoc_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let database = app.database();
        let all = crate::migration::all();
        // Các migration sau m0007 (index, bảng giới hạn) nằm sau: lùi / tiến tới trước m0007, đi qua cả chúng.
        let at = all.iter().position(|m| m.name() == "m0007_carrier_environment").unwrap();
        let back = u32::try_from(all.len() - at).unwrap();
        let migrator = Migrator::new(vec![ModuleMigrations::new("shipping", all)]).unwrap();

        // Lùi tới trước m0007: schema cũ có `sandbox`, chưa có `environment`.
        migrator.down(database, "shipping", back).await.unwrap();
        insert_old(&app, "a-live", false).await;
        insert_old(&app, "b-test", true).await;

        // Tiến: `sandbox = true` → `sandbox`, còn lại `production`.
        migrator.up(database).await.unwrap();
        let environments = column_of(&app, "environment").await;
        assert_eq!(
            environments,
            [
                ("a-live".to_owned(), "production".to_owned()),
                ("b-test".to_owned(), "sandbox".to_owned())
            ]
        );

        // Lùi lại: khôi phục đúng cờ.
        migrator.down(database, "shipping", back).await.unwrap();
        let flags = column_of(&app, "sandbox").await;
        let truthy = |value: &str| matches!(value, "1" | "true" | "t");
        assert_eq!(
            flags.iter().map(|(name, value)| (name.as_str(), truthy(value))).collect::<Vec<_>>(),
            [("a-live", false), ("b-test", true)]
        );
        migrator.up(database).await.unwrap();
    })
    .await
    .unwrap();
}
