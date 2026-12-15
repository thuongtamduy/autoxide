//! Kế hoạch truy vấn của danh sách nhật ký gửi và hộp thư: trang đầu KHÔNG được đọc mọi dòng của khách rồi sắp
//! (SQLite: `USE TEMP B-TREE FOR ORDER BY`; Postgres: nút `Sort`), vì thời gian đó tăng theo cỡ bảng. Mỗi bộ lọc đi
//! thẳng theo một index khớp lọc + sắp + id. Chạy trên SQLite và Postgres.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::unstable::db::SqlQueries as _;

use super::*;

/// Số dòng dựng sẵn: đủ lớn để Postgres thích index hơn quét cả bảng.
const ROWS: usize = 5000;
/// Số dòng nhật ký của một khách khác.
const OTHER_ROWS: usize = 45_000;

#[tokio::test]
async fn nhat_ky_va_hop_thu_di_theo_index_khong_sap_lai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .user("admin", 1, ADMIN_PERMISSIONS)
            .user("alice", 2, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let statuses = ["queued", "batched", "sent", "failed", "skipped", "canceled"];
        let channels = ["email", "sms", "web_push", "in_app", "mobile_push"];
        let message = |index: usize, tenant_id: TenantKey| crate::entity::Message {
            id: Uuid::now_v7(),
            tenant_id,
            kind: format!("shop.kind_{}", index % 20),
            category: "transactional".to_owned(),
            reason: "activity".to_owned(),
            channel: channels[index % channels.len()].to_owned(),
            user_id: Some(Uuid::from_u128(1 + (index % 50) as u128)),
            address: None,
            locale: "en".to_owned(),
            params: "{}".to_owned(),
            link: None,
            status: statuses[index % statuses.len()].to_owned(),
            skip_reason: String::new(),
            attempts: 0,
            provider_reference: None,
            error_code: None,
            dedupe_key: format!("key-{index}"),
            recipient_key: String::new(),
            created_at: now,
            sent_at: None,
            deliver_after: None,
            mail_extras: None,
        };
        let tx = tenant.db().begin_write().await.unwrap();
        for index in 0..ROWS {
            let user = Uuid::from_u128(1 + (index % 50) as u128);
            tx.insert(message(index, TenantKey::new(tenant.id()))).exec().await.unwrap();
            tx.insert(crate::entity::Inbox {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                user_id: user,
                kind: format!("shop.kind_{}", index % 20),
                category: "transactional".to_owned(),
                reason: "activity".to_owned(),
                title: format!("title {index}"),
                body: String::new(),
                link: None,
                read_at: (index % 3 == 0).then_some(now),
                done: index % 4 == 0,
                done_at: (index % 4 == 0).then_some(now),
                saved: index % 7 == 0,
                created_at: now,
            })
            .exec()
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        // Phần lớn nhật ký thuộc khách khác: quét khoá chính rồi lọc `tenant_id` khi đó tốn hơn, nên kế hoạch phải
        // dùng index bắt đầu bằng `tenant_id` (một khách duy nhất thì quét khoá chính cũng rẻ, test không bắt được
        // index thiếu).
        let other = TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()));
        // tenant-scope: dựng dữ liệu của một khách khác trong test.
        let everyone = all_tenants(app.database()).begin_write().await.unwrap();
        for chunk in 0..OTHER_ROWS / 500 {
            let rows = (0..500).map(|offset| message(ROWS + chunk * 500 + offset, other));
            everyone.insert_many(rows).exec().await.unwrap();
        }
        everyone.commit().await.unwrap();
        let database = all_tenants(app.database());
        if test.backend() == DatabaseBackend::Postgres {
            let tx = database.begin_write().await.unwrap();
            tx.sql("ANALYZE notifications_messages").execute().await.unwrap();
            tx.sql("ANALYZE notifications_inbox").execute().await.unwrap();
            tx.commit().await.unwrap();
        }

        let user = Uuid::from_u128(2);
        // Index mong đợi: danh sách message phải dùng đúng index lọc + id (khoá chính không tính: sắp theo id mà lọc
        // tenant thì quét khoá chính của mọi khách); hộp thư chỉ cần một index của bảng.
        for (who, uri, table, index) in [
            (
                "admin",
                "/messages?limit=20".to_owned(),
                "notifications_messages",
                "notifications_messages_page_idx",
            ),
            (
                "admin",
                "/messages?limit=20&status=failed".to_owned(),
                "notifications_messages",
                "notifications_messages_status_page_idx",
            ),
            (
                "admin",
                "/messages?limit=20&kind=shop.kind_3".to_owned(),
                "notifications_messages",
                "notifications_messages_kind_page_idx",
            ),
            (
                "admin",
                "/messages?limit=20&channel=sms".to_owned(),
                "notifications_messages",
                "notifications_messages_channel_page_idx",
            ),
            (
                "admin",
                format!("/messages?limit=20&user_id={user}"),
                "notifications_messages",
                "notifications_messages_user_idx",
            ),
            (
                "alice",
                "/me/inbox?limit=20".to_owned(),
                "notifications_inbox",
                "notifications_inbox_",
            ),
            (
                "alice",
                "/me/inbox?limit=20&state=done".to_owned(),
                "notifications_inbox",
                "notifications_inbox_",
            ),
            (
                "alice",
                "/me/inbox?limit=20&state=saved".to_owned(),
                "notifications_inbox",
                "notifications_inbox_",
            ),
            (
                "alice",
                "/me/inbox?limit=20&state=all".to_owned(),
                "notifications_inbox",
                "notifications_inbox_",
            ),
            (
                "alice",
                // SQLite đi `unread_page_idx`, Postgres đi `done_page_idx` rồi lọc `read_at`: chỉ kiểm có index, không sắp.
                "/me/inbox?limit=20&unread=true".to_owned(),
                "notifications_inbox",
                "notifications_inbox_",
            ),
        ] {
            let url = format!("/api/v1/notifications{uri}");
            let (answer, statements) = app.statements(app.get(&url).token(who).send()).await;
            let answer = answer.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.json());
            let from = format!("FROM \"{table}\"");
            let list = statements
                .iter()
                .find(|sql| sql.contains(&from) && sql.contains("LIMIT"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            let plan = plan(&database, test.backend(), tenant.id().as_uuid(), list).await;
            let steps: Vec<&String> = plan.iter().filter(|line| line.contains(table)).collect();
            let message = format!("{:?} {uri}: {list}\n{plan:#?}", test.backend());
            assert!(
                steps.iter().all(|line| !line.starts_with(&format!("SCAN {table}"))
                    && !line.contains(&format!("Seq Scan on {table}"))),
                "{message}"
            );
            assert!(
                steps.iter().any(|line| line.contains(index) && line.contains("_idx")),
                "{message}"
            );
            assert!(
                plan.iter().all(|line| !line.contains("TEMP B-TREE")
                    && !line.trim_start().starts_with("->  Sort")
                    && !line.trim_start().starts_with("Sort")),
                "{message}"
            );
        }

        // Số tin chưa đọc: đếm thẳng trên index chứa đủ cột lọc (`read_at`, `done`), không tra từng dòng của bảng
        // (SQLite `COVERING INDEX`, Postgres `Index Only Scan`).
        let url = "/api/v1/notifications/me/inbox/unread-count";
        let (answer, statements) = app.statements(app.get(url).token("alice").send()).await;
        let answer = answer.unwrap();
        assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.json());
        let count = statements
            .iter()
            .find(|sql| sql.contains("FROM \"notifications_inbox\"") && sql.contains("COUNT"))
            .unwrap_or_else(|| panic!("{statements:#?}"));
        let plan = plan(&database, test.backend(), tenant.id().as_uuid(), count).await;
        let message = format!("{:?} unread-count: {count}\n{plan:#?}", test.backend());
        assert!(
            plan.iter().any(|line| line.contains("notifications_inbox_unread_page_idx")
                && (line.contains("COVERING INDEX") || line.contains("Index Only Scan"))),
            "{message}"
        );
    })
    .await
    .unwrap();
}

/// Kế hoạch của câu `sql` (như kernel gửi, tham số là `?` / `$n`). SQLite: `EXPLAIN QUERY PLAN`, tham số để trống.
/// Postgres: `EXPLAIN` sau khi điền tham số, đoán kiểu theo cột đứng trước (chỉ để lập kế hoạch).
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
    let mut inlined = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        let before = &inlined[inlined.len().saturating_sub(30)..];
        let value = if before.ends_with("LIMIT ") {
            "21".to_owned()
        } else if before.ends_with("COUNT(*), ") {
            "0".to_owned()
        } else if before.contains("tenant_id\" = ") {
            format!("'{tenant}'::uuid")
        } else if before.contains("_id\" = ") || before.contains("\"id\" = ") {
            "'00000000-0000-0000-0000-000000000002'::uuid".to_owned()
        } else if before.contains("\"done\" = ") {
            "false".to_owned()
        } else if before.contains("\"saved\" = ") {
            "true".to_owned()
        } else if before.contains("\"status\" = ") {
            "'failed'".to_owned()
        } else if before.contains("\"channel\" = ") {
            "'sms'".to_owned()
        } else if before.contains("\"kind\" = ") {
            "'shop.kind_3'".to_owned()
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
