//! Kế hoạch truy vấn của lượt bàn giao khi xoay khoá chuỗi (`hand_over_step` / `handover_pending`): đi theo index
//! `audit_forgotten_key_idx` `(tenant_id, key_id, subject)` (`m0007_forgotten_key_index`), không đọc hết bằng chứng của
//! khách rồi sắp lại. Chạy trên SQLite và Postgres.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

use crate::chain::tests::database;
use crate::entity::ForgottenSubject;

/// Bằng chứng dựng sẵn của khách mặc định, chia đều cho [`KEYS`] khoá: đủ nhiều để Postgres thích index hơn quét cả
/// bảng (như ở bản thật: bằng chứng của nhiều lượt xoay, mỗi khoá một phần nhỏ).
const ROWS: usize = 3000;
const KEYS: usize = 30;

/// Kế hoạch của `sql` (tham số `:owner`, `:key`, `:after`) trên database đang dùng.
async fn plan(
    database: &autoxide_kernel::database::Database,
    backend: DatabaseBackend,
    sql: &str,
    key: Uuid,
) -> Vec<String> {
    let tenant = DEFAULT_TENANT.as_uuid();
    let tx = all_tenants(database).begin_write().await.unwrap();
    let lines = if backend == DatabaseBackend::Sqlite {
        tx.sql(&format!("EXPLAIN QUERY PLAN {sql}"))
            .bind("owner", tenant)
            .bind("key", key)
            .bind("after", "audit.entry:".to_owned())
            .all::<(i64, i64, i64, String)>()
            .await
            .unwrap()
            .into_iter()
            .map(|(_, _, _, detail)| detail)
            .collect()
    } else {
        tx.sql(&format!("EXPLAIN {sql}"))
            .bind("owner", tenant)
            .bind("key", key)
            .bind("after", "audit.entry:".to_owned())
            .all::<(String,)>()
            .await
            .unwrap()
            .into_iter()
            .map(|(line,)| line)
            .collect()
    };
    tx.rollback().await.unwrap();
    lines
}

// Lô bàn giao: lọc khách + khoá chờ bàn giao, sau con trỏ, sắp theo `subject`; và câu "còn bằng chứng chờ bàn giao
// không". Cả hai đi theo index khớp, không có bước sắp (`TEMP B-TREE` của SQLite, nút `Sort` của Postgres).
#[tokio::test]
async fn ban_giao_di_theo_index_khoa() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let keys: Vec<Uuid> = (0..KEYS).map(|_| Uuid::now_v7()).collect();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        for index in 0..ROWS {
            tx.insert(ForgottenSubject {
                tenant_id: TenantKey::new(DEFAULT_TENANT),
                subject: format!("auth.user:{}", Uuid::now_v7()),
                key_id: keys[index % keys.len()],
                mac: "0".repeat(64),
                created_at: Timestamp::now(),
            })
            .exec()
            .await
            .unwrap();
        }
        if test.backend() == DatabaseBackend::Postgres {
            tx.sql("ANALYZE audit_forgotten").execute().await.unwrap();
        }
        tx.commit().await.unwrap();

        let batch = "SELECT tenant_id, subject, key_id, mac, created_at FROM audit_forgotten \
                     WHERE tenant_id = :owner AND key_id IN (:key) AND subject > :after ORDER BY subject ASC LIMIT 3";
        let pending = "SELECT 1 FROM audit_forgotten WHERE tenant_id = :owner AND key_id IN (:key) LIMIT 1";
        // Câu "còn không" hỏi chủ yếu khi đã bàn giao xong (khoá cũ không còn dòng nào): không được quét hết bằng chứng.
        for (sql, key) in [(batch, keys[0]), (pending, Uuid::now_v7())] {
            let plan = plan(&database, test.backend(), sql, key).await;
            let message = format!("{sql}\n{plan:#?}");
            assert!(plan.iter().any(|line| line.contains("audit_forgotten_key_idx")), "{message}");
            assert!(
                plan.iter().all(|line| !line.contains("TEMP B-TREE")
                    && !line.trim_start().trim_start_matches("->").trim_start().starts_with("Sort")),
                "{message}"
            );
        }
    })
    .await
    .unwrap();
}
