//! Kế hoạch truy vấn của danh sách ghi chú: trang đầu của danh sách KHÔNG được đọc mọi dòng của phạm vi rồi sắp
//! (SQLite: `USE TEMP B-TREE FOR ORDER BY`; Postgres: nút `Sort`), vì thời gian đó tăng theo cỡ bảng. Mỗi phạm vi
//! (cả khách, của mình) × mỗi cách sắp phải đi thẳng theo một index khớp lọc + sắp + id. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::Note;

/// Số ghi chú dựng sẵn: đủ lớn để Postgres thích index hơn quét cả bảng.
const ROWS: usize = 5000;

#[tokio::test]
async fn danh_sach_di_theo_index_khong_sap_lai() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .member(
                "admin",
                1,
                root,
                &[("notes.read", Scope::Tenant), ("notes.read_personal", Scope::Tenant)],
            )
            .member("ada", 2, root, &[("notes.read", Scope::Own)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let tx = tenant.db().begin_write().await.unwrap();
        for index in 0..ROWS {
            let note = Note {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: root.as_uuid(),
                owner_id: Uuid::from_u128(1 + (index % 50) as u128),
                title: format!("note {index}"),
                title_folded: format!("note {index}"),
                body: String::new(),
                created_at: now,
                updated_at: now,
                // 1 trên 10 ghi chú nằm trong thùng rác: bộ lọc "còn sống" có việc để làm.
                deleted_at: (index % 10 == 0).then_some(now),
                deleted_by: None,
            };
            tx.insert(note).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        let database = autoxide_testkit::all_tenants(app.database());
        if test.backend() == DatabaseBackend::Postgres {
            let tx = database.begin_write().await.unwrap();
            tx.sql("ANALYZE notes_note").execute().await.unwrap();
            tx.commit().await.unwrap();
        }

        // Mỗi phạm vi (cả khách: quản trị; của mình + được chia: Ada) × cách sắp: trang đầu đi thẳng theo một index
        // của `notes_note`, không đọc cả phạm vi rồi sắp.
        for (who, query) in [
            ("admin", "limit=20"),
            ("admin", "limit=20&order=asc"),
            ("admin", "limit=20&sort=title"),
            ("admin", "limit=20&sort=updated"),
            ("ada", "limit=20"),
            ("ada", "limit=20&sort=title"),
            ("ada", "limit=20&sort=updated"),
        ] {
            let url = format!("/api/v1/notes?{query}");
            let (answer, statements) = app.statements(app.get(&url).token(who).send()).await;
            let answer = answer.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.json());
            let list = statements
                .iter()
                .find(|sql| sql.contains("FROM \"notes_note\"") && sql.contains("LIMIT"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            let plan = plan(&database, test.backend(), tenant.id().as_uuid(), list).await;
            let note_steps: Vec<&String> =
                plan.iter().filter(|line| line.contains("notes_note")).collect();
            let message = format!("{:?} {who} {query}: {plan:#?}", test.backend());
            // Không bao giờ đọc cả bảng.
            assert!(
                note_steps.iter().all(|line| !line.starts_with("SCAN notes_note")
                    && !line.contains("Seq Scan on notes_note")),
                "{message}"
            );
            assert!(
                note_steps.iter().any(|line| line.contains("_idx") || line.contains("_pkey")),
                "{message}"
            );
            if who == "admin" {
                // Cả khách: index khớp lọc + sắp + id thì không còn bước sắp nào (`TEMP B-TREE` của SQLite, nút
                // `Sort` của Postgres).
                assert!(
                    plan.iter().all(|line| !line.contains("TEMP B-TREE")
                        && !line.trim().starts_with("->  Sort")
                        && !line.trim_start().starts_with("Sort")),
                    "{message}"
                );
            } else {
                // Nhánh "của mình" đi theo index có `owner_id` khớp cách sắp; không bước nào đi index sắp của cả
                // khách kèm lọc (chậm dần theo cỡ khách).
                let own = match query {
                    "limit=20" => "notes_note_owner_idx",
                    "limit=20&sort=title" => "notes_note_owner_title_unique",
                    _ => "notes_note_owner_updated_idx",
                };
                assert!(note_steps.iter().any(|line| line.contains(own)), "{message}");
                assert!(
                    note_steps.iter().all(|line| !line.contains("notes_note_title_idx")
                        && !line.contains("notes_note_updated_idx")),
                    "{message}"
                );
            }
        }
    })
    .await
    .unwrap();
}

/// Kế hoạch của câu `sql` (như kernel gửi, tham số là `?` / `$n`). SQLite: `EXPLAIN QUERY PLAN`, tham số để trống.
/// Postgres: `EXPLAIN` sau khi điền tham số.
pub(crate) async fn plan(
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
    // Postgres không cho `EXPLAIN` câu còn tham số qua đường này: thay mỗi `$n` bằng một giá trị cùng kiểu, đoán theo
    // chữ đứng trước nó (chỉ để lập kế hoạch; khách và người dùng là của dữ liệu dựng ở trên, nên số dòng ước lượng
    // đúng như thật).
    let mut inlined = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        let before = &inlined[inlined.len().saturating_sub(30)..];
        let value = if before.ends_with("LIMIT ") {
            "21".to_owned()
        } else if before.contains("expires_at") {
            "Timestamp::now()".to_owned()
        } else if before.contains("tenant_id\" = ") {
            format!("'{tenant}'::uuid")
        } else if before.contains("_id\" = ") || before.contains("\"id\" = ") {
            "'00000000-0000-0000-0000-000000000002'::uuid".to_owned()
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
