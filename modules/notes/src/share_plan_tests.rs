//! Đo câu con OR của chia sẻ (rủi ro còn lại "chưa đo trên SQLite"): danh sách ghi chú của người chỉ thấy
//! ghi chú của mình CỘNG ghi chú được chia (`Principal::scope_on`) là một câu `… WHERE (phạm vi) OR id IN (SELECT
//! object_id FROM kernel_shares WHERE …)`. Trên SQLite, câu con phải dò `kernel_shares` bằng index (không quét cả
//! bảng), và danh sách trên vài nghìn ghi chú vẫn nhanh. Số đo in ra stderr (`--nocapture`). Chạy trên SQLite và
//! Postgres (kế hoạch truy vấn đọc bằng `EXPLAIN` của từng database).
//!
//! Một trang chạy hai nhánh (`Cond::either`, 09/12/2026): ghi chú của mình theo index `(tenant_id, owner_id, id)`, ghi
//! chú được chia đi từ danh sách chia sẻ rồi tra khoá chính — không bước nào đọc mọi ghi chú thấy được (trước đó nhánh
//! OR làm SQLite đọc mọi ghi chú của khách và sắp bằng B-tree tạm, tuyến tính theo số ghi chú). Số đo: `docs/BENCHMARKS.md`.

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
                org_id: a.as_uuid(),
                owner_id: owner,
                title: format!("note {index}"),
                title_folded: format!("note {index}"),
                body: String::new(),
                created_at: now,
                updated_at: now,
                deleted_at: None,
                deleted_by: None,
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
        // Ghi chú được chia mới nhất được chia thêm lần nữa (editor): danh sách khoá có id trùng. Người xem không sở
        // hữu ghi chú nào, nên trang chỉ đến từ nhánh "được chia": trang 19 dòng vẫn phải báo còn trang sau.
        let newest = ids.iter().step_by(NOTES / SHARED).next_back().unwrap();
        let body = json!({
            "object_kind": "notes.note", "object_id": newest,
            "subject_kind": "user", "subject_id": viewer, "relation": "editor",
        });
        let shared = app.post("/api/v1/kernel/shares").token("north").json(body).send().await.unwrap();
        assert_eq!(shared.status_code().as_u16(), 201, "{}", shared.json());
        let page = app.get("/api/v1/notes?limit=19").token("viewer").send().await.unwrap().json();
        assert_eq!(page["data"].as_array().unwrap().len(), SHARED - 1, "{page}");
        assert!(page["pagination"]["next_cursor"].is_string(), "{page}");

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
            // Trang theo hai nhánh (`Cond::either`): không bước nào đọc ghi chú chỉ theo khách (đọc mọi ghi chú thấy
            // được rồi sắp) — nhánh "của mình" theo `(tenant_id, owner_id)`, nhánh "được chia" tra khoá chính.
            let notes: Vec<&&str> =
                details.iter().filter(|detail| detail.contains("notes_note")).collect();
            assert!(
                notes.iter().any(|detail| detail.contains("tenant_id=? AND owner_id=?"))
                    && notes.iter().any(|detail| detail.contains("id=?)"))
                    && notes.iter().all(|detail| !detail.ends_with("(tenant_id=?)")
                        && !detail.starts_with("SCAN notes_note")),
                "the page of shareable notes reads every visible note: {details:#?}"
            );
        } else {
            // Postgres: cùng điều khẳng định bằng `EXPLAIN` của nó — câu con chia sẻ dò `kernel_shares` bằng index, và
            // không bước nào quét cả `notes_note`.
            let list = statements
                .iter()
                .find(|sql| sql.contains("notes_note") && sql.contains("kernel_shares"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            let plan = crate::list_plan_tests::plan(
                &autoxide_testkit::all_tenants(app.database()),
                test.backend(),
                tenant.id().as_uuid(),
                list,
            )
            .await;
            eprintln!("[đo] kế hoạch Postgres: {plan:#?}");
            let on = |table: &str| -> Vec<&String> {
                plan.iter().filter(|line| line.contains(&format!(" on {table}"))).collect()
            };
            assert!(
                !on("kernel_shares").is_empty()
                    && on("kernel_shares").iter().all(|line| line.contains("Index")),
                "the share subquery scans kernel_shares without an index: {plan:#?}"
            );
            assert!(
                !on("notes_note").is_empty()
                    && on("notes_note").iter().all(|line| line.contains("Index")),
                "the page of shareable notes reads every visible note: {plan:#?}"
            );
        }
    })
    .await
    .unwrap();
}

// Trang của danh sách "của mình HOẶC được chia" chạy hai nhánh (`Cond::either`): kết quả phải đúng như điều kiện OR —
// mọi trang nối lại đủ mọi ghi chú thấy được, mỗi ghi chú một lần (kể cả ghi chú vừa của mình vừa được chia), đúng
// thứ tự cả hai chiều, `total` đúng; không thấy ghi chú ngoài phạm vi.
#[tokio::test]
async fn trang_qua_hai_nhanh_dung_nhu_dieu_kien_or() {
    TestDatabase::run(async |test| {
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let owner = Uuid::from_u128(1);
        let viewer = Uuid::from_u128(2);
        let grant = |org, scope| ("notes.read".to_owned(), Grant::new(org, scope));
        let write = |org, scope| ("notes.write".to_owned(), Grant::new(org, scope));
        // Chia ghi chú của người khác đòi `notes.read_personal` (`ShareKind::guarded_by`).
        let personal = |org, scope| ("notes.read_personal".to_owned(), Grant::new(org, scope));
        let app = TestApp::builder(test)
            .principal(
                "north",
                Principal::with_grants(
                    owner,
                    [
                        grant(a, Scope::Subtree),
                        write(a, Scope::Subtree),
                        grant(b, Scope::Subtree),
                        write(b, Scope::Subtree),
                        personal(a, Scope::Subtree),
                        personal(b, Scope::Subtree),
                    ],
                ),
            )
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

        // 40 ghi chú của người khác ở A, 25 của người xem ở B, 10 của người khác ở B (người xem không thấy), xen nhau.
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let (mut others, mut mine, mut hidden) = (Vec::new(), Vec::new(), Vec::new());
        let tx = tenant.db().begin_write().await.unwrap();
        for index in 0..75 {
            let (org, who, list) = match index {
                65.. => (b, owner, &mut hidden),
                0..50 if index % 2 == 0 => (b, viewer, &mut mine),
                _ => (a, owner, &mut others),
            };
            let note = Note {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org.as_uuid(),
                owner_id: who,
                title: format!("note {index}"),
                title_folded: format!("note {index}"),
                body: String::new(),
                created_at: now,
                updated_at: now,
                deleted_at: None,
                deleted_by: None,
            };
            list.push(note.id);
            tx.insert(note).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        assert_eq!((others.len(), mine.len(), hidden.len()), (40, 25, 10));
        // Chia cho người xem: 15 ghi chú của người khác, và 5 ghi chú của chính người xem (khớp cả hai nhánh).
        let shared: Vec<Uuid> =
            others.iter().step_by(2).take(15).chain(mine.iter().step_by(5)).copied().collect();
        assert_eq!(shared.len(), 20);
        for id in &shared {
            let body = json!({
                "object_kind": "notes.note", "object_id": id,
                "subject_kind": "user", "subject_id": viewer, "relation": "viewer",
            });
            let answer =
                app.post("/api/v1/kernel/shares").token("north").json(body).send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), 201, "{}", answer.json());
        }
        // Một ghi chú được chia hai lần (viewer và editor): danh sách khoá có id trùng, trang vẫn đếm nó một lần.
        let body = json!({
            "object_kind": "notes.note", "object_id": shared[3],
            "subject_kind": "user", "subject_id": viewer, "relation": "editor",
        });
        let answer =
            app.post("/api/v1/kernel/shares").token("north").json(body).send().await.unwrap();
        assert_eq!(answer.status_code().as_u16(), 201, "{}", answer.json());
        let mut expected: Vec<Uuid> = mine.iter().chain(shared.iter()).copied().collect();
        expected.sort();
        expected.dedup();
        assert_eq!(expected.len(), 40);

        for (order, limit) in [("desc", 7), ("asc", 7), ("desc", 40), ("asc", 1)] {
            let mut seen = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut url = format!("/api/v1/notes?limit={limit}&order={order}&count=true");
                if let Some(cursor) = &cursor {
                    url.push_str(&format!("&cursor={cursor}"));
                }
                let answer = app.get(&url).token("viewer").send().await.unwrap();
                assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.json());
                let body = answer.json();
                let page: Vec<Uuid> = body["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|note| note["id"].as_str().unwrap().parse().unwrap())
                    .collect();
                assert!(page.len() <= limit, "{body}");
                if cursor.is_none() {
                    assert_eq!(body["pagination"]["total"], 40, "{body}");
                }
                seen.extend(page);
                match body["pagination"]["next_cursor"].as_str() {
                    Some(next) => cursor = Some(next.to_owned()),
                    None => break,
                }
            }
            let mut wanted = expected.clone();
            if order == "desc" {
                wanted.reverse();
            }
            assert_eq!(seen, wanted, "order {order}, limit {limit}");
        }
    })
    .await
    .unwrap();
}
