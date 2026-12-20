//! Kế hoạch truy vấn của lượt bàn giao khi xoay khoá chuỗi (`hand_over_step` / `handover_pending`): đi theo index
//! `audit_forgotten_key_idx` `(tenant_id, key_id, subject)` (`m0007_forgotten_key_index`), không đọc hết bằng chứng của
//! khách rồi sắp lại. Chạy trên SQLite và Postgres.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::{Queries as _, TenantKey};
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
// không". Cả hai đi theo index khớp, không có bước sắp (`TEMP B-TREE` của SQLite, nút `Sort` / `Incremental Sort` của
// Postgres).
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
                    && !line.contains("Sort  (cost")),
                "{message}"
            );
        }
    })
    .await
    .unwrap();
}

/// Kiểm chuỗi theo lô (2 dòng): dòng về tài khoản bị bỏ dữ liệu khi xoá tài khoản, dòng `USER_DELETED` nằm ở lô SAU —
/// vẫn được nhận (bằng chứng tra theo subject, không theo lô). Dòng `USER_DELETED` chèn ngoài chuỗi (`sequence` trống)
/// không làm bằng chứng được: dòng bỏ dữ liệu dựa vào nó bị báo.
#[tokio::test]
async fn xoa_tai_khoan_o_lo_sau_van_duoc_nhan() {
    use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
    use serde_json::json;

    use crate::chain::Verdict;
    use crate::chain::keys_of;
    use crate::chain::tests::{recorder, tenant_keys};

    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = || {
            autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                .default_tenant()
        };
        let event = |name: &str, user: Uuid, payload: serde_json::Value| {
            Delivered::new(tenant(), "auth", name.to_owned(), payload)
                .actor(Actor::user(user))
                .subject(Some(format!("auth.user:{user}")))
                .occurred_at(Timestamp::now())
        };
        let recorder = recorder(&database);
        let user = Uuid::now_v7();
        let mut before_deletion = Vec::new();
        for _ in 0..3 {
            let updated = event("auth.user_updated", user, json!({"after": {"name": "Ada"}}));
            recorder.handle(&updated).await.unwrap();
            before_deletion.push(updated.id);
        }
        for _ in 0..3 {
            let other = event("auth.user_updated", Uuid::now_v7(), json!({"after": {"name": "Bob"}}));
            recorder.handle(&other).await.unwrap();
        }
        let deleted = event(autoxide_kernel::privacy::USER_DELETED, user, json!({"before": {"id": user}}));
        recorder.handle(&deleted).await.unwrap();
        // Xoá tài khoản bỏ dữ liệu các dòng trước về nó (chỉ dòng xoá ở lô sau làm bằng chứng cho chúng).
        let erased: Vec<(Uuid, Option<String>)> = all_tenants(&database)
            .read_latest()
            .find::<crate::entity::AuditEntry>()
            .filter(crate::entity::AuditEntry::ID.is_in(before_deletion.iter().copied()))
            .select((crate::entity::AuditEntry::ID, crate::entity::AuditEntry::AFTER))
            .all()
            .await
            .unwrap();
        assert_eq!(erased.len(), 3);
        assert!(erased.iter().all(|(_, after)| after.is_none()), "{erased:?}");
        let known = keys_of(&tenant_keys(&database)).await.unwrap();
        let tenant_key = TenantKey::new(DEFAULT_TENANT);
        let check = async || {
            crate::chain::verify_with(&all_tenants(&database).read(), tenant_key, &known, true, 2)
                .await
                .unwrap()
        };
        assert!(matches!(check().await, Verdict::Intact(7)), "{:?}", check().await);

        // Tài khoản khác: dòng của nó bị bỏ dữ liệu bằng tay, "bằng chứng" là dòng xoá chèn ngoài chuỗi.
        let victim = Uuid::now_v7();
        let row = event("auth.user_updated", victim, json!({"after": {"name": "Eve"}}));
        recorder.handle(&row).await.unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE id = :id")
            .bind("id", row.id)
            .execute()
            .await
            .unwrap();
        tx.sql(
            "INSERT INTO audit_entry (tenant_id, id, module, action, subject, occurred_at, recorded_at, org_id) \
             VALUES (:t, :id, 'auth', :action, :subject, :at, :at, :t)",
        )
        .bind("t", DEFAULT_TENANT.as_uuid())
        .bind("id", Uuid::now_v7())
        .bind("action", autoxide_kernel::privacy::USER_DELETED.to_owned())
        .bind("subject", format!("auth.user:{victim}"))
        .bind("at", Timestamp::now())
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(
            matches!(check().await, Verdict::Broken { id: Some(id), .. } if id == row.id),
            "{:?}",
            check().await
        );
    })
    .await
    .unwrap();
}
