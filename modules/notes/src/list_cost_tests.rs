//! Chi phí trang danh sách ghi chú: số câu SQL của một trang KHÔNG tăng theo số dòng (không N+1 khi che theo chủ hay
//! tra chia sẻ), dù trang trộn ghi chú của nhiều chủ, ghi chú được chia sẻ và ghi chú bị che. In thời gian trang 50 /
//! 100 dòng (`[đo]`, không khẳng định: máy CI chậm nhanh khác nhau). Chạy trên SQLite và Postgres.

use std::time::Instant;

use autoxide_kernel::access::Scope;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::entity::Note;

/// Số ghi chú dựng sẵn và số chủ khác nhau của chúng.
const ROWS: usize = 2000;
const OWNERS: usize = 200;
/// Chủ có tài khoản đăng nhập (`ada`, id 1): chia sẻ vài ghi chú của mình cho `boss`.
const ADA: u128 = 1;
const BOSS: u128 = 1000;

#[tokio::test]
async fn so_cau_sql_cua_trang_khong_tang_theo_so_dong() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            // Đọc cả khách nhưng thiếu `notes.read_personal`: ghi chú của người khác bị che, trừ ghi chú được chia sẻ.
            .member("boss", BOSS, root, &[("notes.read", Scope::Tenant)])
            .member(
                "auditor",
                BOSS + 1,
                root,
                &[("notes.read", Scope::Tenant), ("notes.read_personal", Scope::Tenant)],
            )
            .member("ada", ADA, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let tx = tenant.db().begin_write().await.unwrap();
        let mut ada_notes = Vec::new();
        for index in 0..ROWS {
            // Ghi chú mới nhất (cuối vòng) là của Ada.
            let owner = 1 + ((ROWS - 1 - index) % OWNERS) as u128;
            let id = Uuid::now_v7();
            if owner == ADA {
                ada_notes.push(id);
            }
            let note = Note {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: root.as_uuid(),
                owner_id: Uuid::from_u128(owner),
                title: format!("note {index}"),
                title_folded: format!("note {index}"),
                body: format!("body {index}"),
                created_at: now,
                updated_at: now,
                deleted_at: None,
                deleted_by: None,
            };
            tx.insert(note).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        if test.backend() == DatabaseBackend::Postgres {
            let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            tx.sql("ANALYZE notes_note").execute().await.unwrap();
            tx.commit().await.unwrap();
        }
        // Ghi chú mới nhất của Ada nằm ở trang đầu: chia cho `boss`, để bước che có chia sẻ thật để tra.
        for id in ada_notes.iter().rev().take(3) {
            let body = json!({
                "object_kind": "notes.note", "object_id": id,
                "subject_kind": "user", "subject_id": Uuid::from_u128(BOSS), "relation": "viewer",
            });
            let shared =
                app.post("/api/v1/kernel/shares").token("ada").json(body).send().await.unwrap();
            assert_eq!(shared.status_code().as_u16(), 201, "{}", shared.json());
        }

        for who in ["boss", "auditor", "ada"] {
            let mut counts = Vec::new();
            for limit in [10, 50, 100] {
                let url = format!("/api/v1/notes?limit={limit}");
                // Lần đầu làm nóng (bộ nhớ đệm quyền, kết nối); đo lần sau.
                let _ = app.get(&url).token(who).send().await.unwrap();
                let started = Instant::now();
                let (answer, statements) = app.statements(app.get(&url).token(who).send()).await;
                let elapsed = started.elapsed();
                let page = answer.unwrap().json();
                let rows = page["data"].as_array().unwrap();
                let expected = if who == "ada" { limit.min(ROWS / OWNERS) } else { limit };
                assert_eq!(rows.len(), expected, "{who} {limit}: {page}");
                if who == "boss" {
                    // Ghi chú của người khác tới qua phạm vi: che (bước che tra chia sẻ của cả trang).
                    let masked = rows.iter().filter(|row| row["title"] == "•••").count();
                    assert!(masked > 0, "{who} {limit}: nothing masked");
                }
                eprintln!(
                    "[đo] {:?}: trang {limit} ghi chú của {who} ({ROWS} ghi chú, {OWNERS} chủ): {} câu SQL, {elapsed:?}",
                    test.backend(),
                    statements.len()
                );
                counts.push((limit, statements.len()));
            }
            assert!(
                counts.windows(2).all(|pair| pair[0].1 == pair[1].1),
                "{who}: the statement count grows with the page size: {counts:?}"
            );
        }
    })
    .await
    .unwrap();
}
