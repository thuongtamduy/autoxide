//! Đo câu con OR của chia sẻ (bước 54 P3, rủi ro còn lại "chưa đo trên SQLite"): danh sách ghi chú của người chỉ thấy
//! ghi chú của mình CỘNG ghi chú được chia (`Principal::scope_on`) là một câu `… WHERE (phạm vi) OR id IN (SELECT
//! object_id FROM kernel_shares WHERE …)`. Trên SQLite, câu con phải dò `kernel_shares` bằng index (không quét cả
//! bảng), và danh sách trên vài nghìn ghi chú vẫn nhanh. Số đo in ra stderr (`--nocapture`). Chạy trên SQLite và
//! Postgres (kế hoạch truy vấn chỉ đọc trên SQLite: Postgres có `EXPLAIN` riêng và gate Postgres đo thời gian).
//!
//! Đo 05/12/2026 (3000 ghi chú, 20 được chia, máy cloud 4 CPU): SQLite ~2,3 ms, Postgres ~2,4 ms. Kế hoạch SQLite: câu con
//! dò `kernel_shares` bằng `kernel_shares_page_idx` (khách + loại) rồi lọc bloom; phía `notes_note`, nhánh OR làm SQLite
//! đọc mọi ghi chú của khách qua `notes_note_org_idx` và sắp bằng B-tree tạm — tuyến tính theo số ghi chú của khách,
//! chấp nhận được ở cỡ này; danh sách rất lớn cần đo lại.

use std::time::Instant;

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::entity::Note;
use autoxide_kernel::unstable::db::SqlQueries as _;

const NOTES: usize = 3000;
const SHARED: usize = 20;

#[tokio::test]
async fn cau_con_chia_se_dung_index_va_nhanh() {
    TestDatabase::run(async |test| {
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let owner = Uuid::from_u128(1);
        let viewer = Uuid::from_u128(2);
        let grant = |org, scope| ("notes.read".to_owned(), Grant::new(org, scope));
        let write = |org, scope| ("notes.write".to_owned(), Grant::new(org, scope));
        let app = TestApp::builder(test)
            .principal(
                "north",
                Principal::with_grants(owner, [grant(a, Scope::Subtree), write(a, Scope::Subtree)]),
            )
            // Chỉ ghi chú của mình ở nút B: mọi ghi chú khác thấy được là nhờ chia sẻ.
            .principal("viewer", Principal::with_grants(viewer, [grant(b, Scope::Own)]))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&tx, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&tx, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&tx, DEFAULT_TENANT, b, root, 8).await.unwrap();
        tx.commit().await.unwrap();

        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let mut ids = Vec::with_capacity(NOTES);
        let tx = tenant.db().begin_write().await.unwrap();
        for index in 0..NOTES {
            let note = Note {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: Some(a.as_uuid()),
                owner_id: owner,
                title: format!("note {index}"),
                body: String::new(),
                created_at: now,
                updated_at: now,
            };
            ids.push(note.id);
            tx.insert(note).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        for id in ids.iter().step_by(NOTES / SHARED) {
            let body = json!({
                "object_kind": "notes.note", "object_id": id,
                "subject_kind": "user", "subject_id": viewer, "relation": "viewer",
            });
            let shared =
                app.post("/api/v1/kernel/shares").token("north").json(body).send().await.unwrap();
            assert_eq!(shared.status_code().as_u16(), 201, "{}", shared.json());
        }

        // Lần đầu làm nóng kết nối; đo lần sau.
        let _ = app.get("/api/v1/notes?limit=50").token("viewer").send().await.unwrap();
        let started = Instant::now();
        let (answer, statements) =
            app.statements(app.get("/api/v1/notes?limit=50").token("viewer").send()).await;
        let elapsed = started.elapsed();
        let answer = answer.unwrap();
        assert_eq!(answer.json()["data"].as_array().unwrap().len(), SHARED, "{}", answer.json());
        eprintln!(
            "[đo] {:?}: danh sách ghi chú qua câu con chia sẻ ({NOTES} ghi chú, {SHARED} được chia) mất {elapsed:?}",
            test.backend()
        );
        assert!(elapsed.as_secs() < 2, "the shared-records list took {elapsed:?}");

        if test.backend() == DatabaseBackend::Sqlite {
            let list = statements
                .iter()
                .find(|sql| sql.contains("notes_note") && sql.contains("kernel_shares"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            let plan = autoxide_testkit::all_tenants(app.database())
                .read()
                .sql(&format!("EXPLAIN QUERY PLAN {list}"))
                .all::<(i64, i64, i64, String)>()
                .await
                .unwrap();
            let details: Vec<&str> = plan.iter().map(|(_, _, _, detail)| detail.as_str()).collect();
            eprintln!("[đo] kế hoạch SQLite: {details:#?}");
            let shares: Vec<&&str> =
                details.iter().filter(|detail| detail.contains("kernel_shares")).collect();
            assert!(!shares.is_empty(), "{details:#?}");
            assert!(
                shares.iter().all(|detail| detail.contains("USING") && detail.contains("INDEX")),
                "the share subquery scans kernel_shares without an index: {details:#?}"
            );
        }
    })
    .await
    .unwrap();
}
