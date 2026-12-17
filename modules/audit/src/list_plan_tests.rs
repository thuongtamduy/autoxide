//! Kế hoạch truy vấn của trang audit log lọc theo khoảng thời gian: khoảng rộng (cả tháng) với `limit=50` phải đi thẳng
//! theo index `(tenant_id, id)` — cùng index sắp trang — không đọc cả khoảng rồi sắp (SQLite: `USE TEMP B-TREE FOR ORDER
//! BY`; Postgres: nút `Sort`), vì thời gian đó tăng theo số dòng trong khoảng. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::AuditEntry;

/// Số dòng dựng sẵn: đủ lớn để Postgres thích index hơn quét cả bảng.
const ROWS: i64 = 5000;

#[tokio::test]
async fn loc_khoang_thoi_gian_di_theo_index_id_khong_sap_lai() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .member("auditor", 1, root, &[("audit.read", Scope::Tenant)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        // Mỗi dòng cách nhau 10 phút (~35 ngày); `id` là UUIDv7 sinh lúc xảy ra, như bộ ghi.
        let tx = tenant.db().begin_write().await.unwrap();
        for index in 0..ROWS {
            let at = now - Duration::from_secs(600 * (ROWS - index));
            let millis = u64::try_from(at.as_unix_millis()).unwrap();
            let mut random = [0u8; 10];
            random[..8].copy_from_slice(&index.to_be_bytes());
            let entry = AuditEntry {
                id: uuid::Builder::from_unix_timestamp_millis(millis, &random).into_uuid(),
                tenant_id: TenantKey::new(tenant.id()),
                module: "notes".to_owned(),
                action: "notes.note_created".to_owned(),
                actor_user_id: None,
                actor_api_key_id: None,
                actor_kind: None,
                subject: Some(format!("notes.note:{}", Uuid::now_v7())),
                org_id: root.as_uuid(),
                before: None,
                after: None,
                details: None,
                occurred_at: at,
                recorded_at: at,
                sequence: None,
                payload_hash: None,
                chain_hash: None,
                chain_key_id: None,
                request_id: None,
                client_ip: None,
                client_port: None,
                origin_mac: None,
            };
            tx.insert(entry).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        let database = autoxide_testkit::all_tenants(app.database());
        if test.backend() == DatabaseBackend::Postgres {
            let tx = database.begin_write().await.unwrap();
            tx.sql("ANALYZE audit_entry").execute().await.unwrap();
            tx.commit().await.unwrap();
        }

        let at = |time: Timestamp| time.to_rfc3339().replace('+', "%2B");
        let (from, to) = (now - Duration::from_hours(30 * 24), now - Duration::from_hours(24));
        for query in [
            format!("limit=50&from={}&to={}", at(from), at(to)),
            format!("limit=50&order=asc&from={}&to={}", at(from), at(to)),
            format!("limit=50&from={}", at(from)),
        ] {
            let url = format!("/api/v1/audit?{query}");
            let (answer, statements) = app.statements(app.get(&url).token("auditor").send()).await;
            let answer = answer.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.json());
            assert_eq!(answer.json()["data"].as_array().unwrap().len(), 50, "{query}");
            let list = statements
                .iter()
                .find(|sql| sql.contains("FROM \"audit_entry\"") && sql.contains("LIMIT"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            let plan = plan(&database, test.backend(), tenant.id().as_uuid(), list).await;
            let message = format!("{:?} {query}: {plan:#?}\n{list}", test.backend());
            assert!(
                plan.iter().all(|line| !line.starts_with("SCAN audit_entry")
                    && !line.contains("Seq Scan on audit_entry")),
                "{message}"
            );
            assert!(
                plan.iter().all(|line| !line.contains("TEMP B-TREE")
                    && !line.trim().starts_with("->  Sort")
                    && !line.trim_start().starts_with("Sort")),
                "{message}"
            );
        }

        // Kết quả vẫn đúng tới biên: `from` gồm, `to` không gồm, kể cả dòng nằm sát biên.
        let edge = now - Duration::from_secs(600 * 10);
        let url = format!(
            "/api/v1/audit?limit=50&order=asc&from={}&to={}",
            at(edge),
            at(edge + Duration::from_secs(600 * 3))
        );
        let answer = app.get(&url).token("auditor").send().await.unwrap();
        let rows = answer.json()["data"].as_array().unwrap().clone();
        assert_eq!(rows.len(), 3, "{rows:#?}");
    })
    .await
    .unwrap();
}

/// Kế hoạch của câu `sql` (như kernel gửi, tham số là `?` / `$n`). SQLite: `EXPLAIN QUERY PLAN`, tham số để trống.
/// Postgres: `EXPLAIN` sau khi điền tham số theo chữ đứng trước nó.
async fn plan(
    database: &autoxide_kernel::db::AllTenants<'_>,
    backend: DatabaseBackend,
    tenant: Uuid,
    sql: &str,
) -> Vec<String> {
    if backend == DatabaseBackend::Sqlite {
        return database
            .read()
            .sql(&format!("EXPLAIN QUERY PLAN {sql}"))
            .all::<(i64, i64, i64, String)>()
            .await
            .unwrap()
            .into_iter()
            .map(|(_, _, _, detail)| detail)
            .collect();
    }
    let now = Timestamp::now();
    let mut inlined = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        let before = &inlined[inlined.len().saturating_sub(30)..];
        let value = if before.ends_with("LIMIT ") {
            "51".to_owned()
        } else if before.contains("tenant_id\" = ") {
            format!("'{tenant}'::uuid")
        } else if before.contains("\"id\" >= ") || before.contains("\"id\" < ") {
            let days = if before.contains(">=") { 30 } else { 1 };
            let edge = now - Duration::from_hours(days * 24);
            let millis = u64::try_from(edge.as_unix_millis()).unwrap();
            format!(
                "'{}'::uuid",
                uuid::Builder::from_unix_timestamp_millis(millis, &[0; 10]).into_uuid()
            )
        } else if before.contains("occurred_at\" >= ") {
            format!("'{}'::timestamptz", (now - Duration::from_hours(30 * 24)).to_rfc3339())
        } else if before.contains("occurred_at\" < ") {
            format!("'{}'::timestamptz", (now - Duration::from_hours(24)).to_rfc3339())
        } else {
            "'x'".to_owned()
        };
        inlined.push_str(&value);
        rest = &rest[at + 1 + digits..];
    }
    inlined.push_str(rest);
    database
        .read()
        .sql(&format!("EXPLAIN {inlined}"))
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(line,)| line)
        .collect()
}
