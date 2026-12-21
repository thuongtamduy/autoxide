//! Test của job dọn key hết hạn (cả SQLite và Postgres): xoá theo lô có giới hạn, lặp tới hết, của mọi khách trên
//! database, giữ key còn hạn.

use super::*;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::module::Module as _;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};

fn record(tenant: &TenantContext, key: String, expires_at: Timestamp) -> Row {
    Row {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        scope: "s".to_owned(),
        key,
        fingerprint: "f".to_owned(),
        status: Some(201),
        headers: None,
        body: Some(b"ok".to_vec()),
        locked_until: expires_at,
        expires_at,
        created_at: expires_at,
    }
}

/// Thêm `expired` key hết hạn và `fresh` key còn hạn cho `tenant`.
async fn seed(tenant: &TenantContext, expired: usize, fresh: usize) {
    let (past, future) =
        (Timestamp::now() - Duration::from_secs(60), Timestamp::now() + Duration::from_hours(1));
    let transaction = tenant.db().begin_write().await.unwrap();
    for index in 0..expired {
        transaction.insert(record(tenant, format!("old-{index}"), past)).exec().await.unwrap();
    }
    for index in 0..fresh {
        transaction.insert(record(tenant, format!("new-{index}"), future)).exec().await.unwrap();
    }
    transaction.commit().await.unwrap();
}

async fn remaining(database: &autoxide_kernel::database::Database) -> Vec<String> {
    let rows = all_tenants(database).read_latest().find::<Row>().all().await.unwrap();
    let mut keys: Vec<String> = rows.into_iter().map(|row| row.key).collect();
    keys.sort();
    keys
}

/// Số key hết hạn không chia hết cho cỡ lô, chia hết, và nhiều hơn một lô: lô nào cũng xoá hết phần hết hạn của mọi
/// khách (cả khách có database chung và khách có database riêng), không đụng key còn hạn.
#[tokio::test]
async fn don_theo_lo_toi_het_va_giu_key_con_han() {
    for (expired_a, expired_default, batch) in [(7, 8, 4), (10, 10, 5), (3, 2, 1000), (0, 0, 4)] {
        TestDatabase::run(async |test| {
            let app = TestApp::builder(test)
                .tenant("a")
                .tenant_dedicated("b")
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let (a, b, default) = (
                app.tenant("a").await.unwrap(),
                app.tenant("b").await.unwrap(),
                app.default_tenant(),
            );
            seed(&a, expired_a, 2).await;
            seed(&default, expired_default, 1).await;
            seed(&b, 6, 1).await;

            let context = JobContext::for_database(
                app.database().clone(),
                CLEANUP,
                serde_json::Value::Null,
                1,
            )
            .declared_by(&crate::module().manifest());
            let removed = remove_expired(&context, Timestamp::now(), batch).await.unwrap();
            assert_eq!(removed, (expired_a + expired_default) as u64, "batch {batch}");
            let kept = remaining(app.database()).await;
            assert_eq!(kept, ["new-0", "new-0", "new-1"], "batch {batch}");
            // Chạy lại: không còn gì để dọn.
            assert_eq!(remove_expired(&context, Timestamp::now(), batch).await.unwrap(), 0);

            // Khách `b` ở database riêng: job của database đó dọn phần của nó.
            let on_b =
                JobContext::for_database(b.database().clone(), CLEANUP, serde_json::Value::Null, 1)
                    .declared_by(&crate::module().manifest());
            assert_eq!(
                remove_expired(&on_b, Timestamp::now(), batch).await.unwrap(),
                6,
                "batch {batch}"
            );
            assert_eq!(remaining(b.database()).await, ["new-0"]);
        })
        .await
        .unwrap();
    }
}

/// Job thật (`Cleanup`) dọn hơn một lô mặc định.
#[tokio::test]
async fn job_don_hon_mot_lo_mac_dinh() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let tenant = app.default_tenant();
        let total = usize::try_from(CLEANUP_BATCH).unwrap() * 2 + 5;
        seed(&tenant, total, 2).await;
        let context =
            JobContext::for_database(app.database().clone(), CLEANUP, serde_json::Value::Null, 1)
                .declared_by(&crate::module().manifest());
        Cleanup.run(&context).await.unwrap();
        assert_eq!(remaining(app.database()).await, ["new-0", "new-1"]);
    })
    .await
    .unwrap();
}

/// Hạn lưu khai ở manifest và hạn ghi vào `expires_at` cùng suy từ một hằng.
#[test]
fn han_luu_khai_o_manifest_khop_han_ghi_vao_dong() {
    assert_eq!(KEEP, Duration::from_hours(24 * i64::from(KEEP_DAYS)));
}
