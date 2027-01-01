//! Người làm ở một nhánh không thấy dữ liệu nhánh khác qua đường phụ (cả SQLite và Postgres): "hoạt động gần đây"
//! (`GET /api/v1/audit/activity`) chỉ có mục về bản ghi người gọi đọc được —
//! cùng phạm vi với REST đọc chính bản ghi đó; trang và cursor vẫn đúng. Bản ghi là ghi chú của module mẫu `notes`
//! (thêm vào cạnh mọi module của binary), gắn với nút tổ chức.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

struct Setup {
    app: TestApp,
    north: OrgId,
    south: OrgId,
}

/// Người đọc ghi chú của cả khách, thêm các quyền `more`.
fn readers(user: u128, more: &[(OrgId, &str, Scope)]) -> Principal {
    let all = [(root_of(DEFAULT_TENANT), "notes.read", Scope::Tenant)];
    let grants = all.iter().chain(more);
    let grants = grants.map(|(org, name, scope)| ((*name).to_owned(), Grant::new(*org, *scope)));
    Principal::with_grants(Uuid::from_u128(user), grants)
}

/// Cây: gốc → bắc, gốc → nam. `admin` có mọi quyền; `north` đọc và viết ghi chú chỉ ở nhánh bắc (`subtree`).
async fn setup(test: &TestDatabase) -> Setup {
    let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
    let grants = [("notes.read", Scope::Subtree), ("notes.write", Scope::Subtree)];
    let mut builder = TestApp::builder(test)
        .principal("admin", Principal::with_all_permissions(Uuid::from_u128(1)))
        .member("north", 2, north, &grants)
        .principal("reader", readers(3, &[]))
        .principal("writes_north", readers(4, &[(north, "notes.write", Scope::Subtree)]))
        .principal("stale", {
            let step_up = StepUp::new(None, Duration::from_mins(15));
            readers(6, &[(root_of(DEFAULT_TENANT), "notes.write", Scope::Tenant)])
                .with_step_up(step_up.with_marked(["notes.write".to_owned()]))
        })
        .principal(
            "writes_all",
            readers(5, &[(root_of(DEFAULT_TENANT), "notes.write", Scope::Tenant)]),
        );
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.module(autoxide_notes::module()).build().await.unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    // Module `organizations` có thể đã tạo nút gốc.
    let _ = OrgTree::insert_root(&write, DEFAULT_TENANT).await;
    let root = root_of(DEFAULT_TENANT);
    OrgTree::insert(&write, DEFAULT_TENANT, north, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, south, root, 8).await.unwrap();
    write.commit().await.unwrap();
    Setup { app, north, south }
}

async fn call(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = app.request(method, uri).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

/// Giao hết event đang chờ (audit ghi dòng khi nhận event).
async fn drain(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap();
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

/// Ghi chú `title` ở nút `org` (`None`: không gắn nút), do `who` viết; trả id.
async fn note(app: &TestApp, who: &str, org: Option<OrgId>, title: &str) -> String {
    let body = json!({"title": title, "org_id": org.map(|org| org.as_uuid())});
    let (status, created) = call(app, who, "POST", "/api/v1/notes", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Chủ thể (`subject`, `notes.note:<id>`) của mọi dòng hoạt động `who` thấy, theo từng trang `limit` (đi hết `next_cursor`).
async fn activity(app: &TestApp, who: &str, limit: u32) -> Vec<String> {
    let mut subjects = Vec::new();
    let mut uri = format!("/api/v1/audit/activity?limit={limit}");
    loop {
        let (status, page) = call(app, who, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let data = page["data"].as_array().unwrap();
        assert!(data.len() <= limit as usize, "{page}");
        subjects.extend(data.iter().map(|line| line["subject"].as_str().unwrap().to_owned()));
        match page["pagination"]["next_cursor"].as_str() {
            Some(cursor) => {
                // Trang giữa luôn đầy: lọc nằm trong câu truy vấn, không cắt sau khi lấy trang.
                assert_eq!(data.len(), limit as usize, "{page}");
                uri = format!("/api/v1/audit/activity?limit={limit}&cursor={cursor}");
            }
            None => break,
        }
    }
    subjects
}

#[tokio::test]
async fn hoat_dong_chi_co_muc_nguoi_goi_doc_duoc() {
    TestDatabase::run(async |test| {
        let Setup { app, north, south } = setup(test).await;
        let south_note = note(&app, "admin", Some(south), "South HR complaints").await;
        let mut north_notes = Vec::new();
        for index in 0..3 {
            north_notes
                .push(note(&app, "north", Some(north), &format!("North note {index}")).await);
        }
        let tenant_note = note(&app, "admin", None, "Confidential admin draft").await;
        drain(&app).await;
        let subject = |id: &String| format!("notes.note:{id}");

        // REST đọc chính các bản ghi: ngoài phạm vi → 404.
        for id in [&south_note, &tenant_note] {
            let (status, _) =
                call(&app, "north", "GET", &format!("/api/v1/notes/{id}"), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        // Người có mọi quyền thấy đủ 5 mục: 3 của nhánh bắc, 1 của nhánh nam, 1 cấp khách.
        let mut every: Vec<String> =
            north_notes.iter().chain([&south_note, &tenant_note]).map(subject).collect();
        every.sort();
        for limit in [2, 100] {
            let mut seen = activity(&app, "admin", limit).await;
            seen.sort();
            assert_eq!(seen, every, "limit {limit}");
        }

        // Người ở nhánh bắc: đúng 3 mục của nhánh bắc, đi từng trang 2 dòng và một trang 100 dòng.
        let mut own: Vec<String> = north_notes.iter().map(subject).collect();
        own.sort();
        for limit in [2, 100] {
            let mut seen = activity(&app, "north", limit).await;
            seen.sort();
            assert_eq!(seen, own, "limit {limit}");
        }
    })
    .await
    .unwrap();
}

/// Trang hoạt động của một ghi chú (`GET /kernel/records/notes.note/{id}/activity`): người đọc ghi chú của cả khách thấy dòng, không
/// thấy tiêu đề; với mọi người khác, ghi chú có thật, ở thùng rác hay không có đều trả cùng một lỗi.
#[tokio::test]
async fn trang_hoat_dong_cua_ghi_chu() {
    TestDatabase::run(async |test| {
        let Setup { app, north, .. } = setup(test).await;
        let real = note(&app, "north", Some(north), "North salaries").await;
        let trashed = note(&app, "north", Some(north), "Old salaries").await;
        let path = format!("/api/v1/notes/{trashed}");
        let (status, _) = call(&app, "north", "DELETE", &path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        drain(&app).await;
        let missing = Uuid::now_v7().to_string();
        let answer = async |who: &str, id: &str| {
            let uri = format!("/api/v1/kernel/records/notes.note/{id}/activity");
            let (status, body) = call(&app, who, "GET", &uri, None).await;
            (status, body["code"].as_str().map(str::to_owned), body)
        };
        let (status, _, body) = answer("admin", &real).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"][0]["action"], "notes.note_created");
        assert!(!body.to_string().contains("salaries"), "{body}");

        // `north` đọc được chính ghi chú đó, nhưng chỉ ở một nhánh: chưa đủ cho trang này.
        for (who, id) in [
            ("admin", &trashed),
            ("admin", &missing),
            ("north", &real),
            ("north", &trashed),
            ("north", &missing),
        ] {
            let (status, code, body) = answer(who, id).await;
            let refused = (StatusCode::NOT_FOUND, Some("kernel.record_not_found"));
            assert_eq!((status, code.as_deref()), refused, "{who}: {body}");
        }

        // Loại bản ghi hiện trong danh sách loại với đúng những người mở được trang đó.
        for (who, listed) in [("admin", true), ("north", false)] {
            let uri = "/api/v1/kernel/records/types?limit=200";
            let (_, types) = call(&app, who, "GET", uri, None).await;
            let kinds = types["data"].as_array().unwrap();
            assert_eq!(kinds.iter().any(|one| one["kind"] == "notes.note"), listed, "{who}");
        }
    })
    .await
    .unwrap();
}

/// Ai chia sẻ ghi chú, lúc nào: trang hoạt động chỉ kể cho người xem được danh sách chia sẻ của chính ghi chú đó; người khác thấy
/// trang như thể không có dòng nào về chia sẻ (không thiếu dòng trong trang, tổng không đếm, con trỏ không dừng ở dòng bị giấu).
#[tokio::test]
async fn chia_se_trong_trang_hoat_dong_theo_quyen_xem_chia_se() {
    TestDatabase::run(async |test| {
        let Setup { app, south, .. } = setup(test).await;
        let id = note(&app, "admin", Some(south), "South plan").await;
        let path = format!("/api/v1/notes/{id}");
        let edit = json!({"body": "changed"});
        let share = json!({
            "object_kind": "notes.note", "object_id": id, "subject_kind": "user",
            "subject_id": Uuid::from_u128(0x77), "relation": "viewer",
        });
        // Thứ tự ghi: tạo, chia sẻ, sửa, thu hồi, chia sẻ lại. Dòng mới nhất là dòng bị giấu.
        let shares = "/api/v1/kernel/shares";
        let (status, made) = call(&app, "admin", "POST", shares, Some(share.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (status, body) = call(&app, "admin", "PATCH", &path, Some(edit)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let revoke = format!("{shares}/{}", made["data"]["id"].as_str().unwrap());
        assert_eq!(call(&app, "admin", "DELETE", &revoke, None).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "admin", "POST", shares, Some(share)).await.0, StatusCode::CREATED);
        // Một lần đọc dữ liệu nhạy cảm của ghi chú: không ai thấy dòng này ở đây, chỉ ở audit log.
        let reads = app.api::<SensitiveReads>().unwrap();
        let inspector = Principal::with_all_permissions(Uuid::from_u128(1));
        let ids = [id.parse().unwrap()];
        let tenant = app.default_tenant();
        reads.record(&tenant, &inspector, "notes", "notes.note", &ids, &["body"]).await.unwrap();
        drain(&app).await;
        let log = format!("/api/v1/audit?subject=notes.note:{id}");
        let (_, log) = call(&app, "admin", "GET", &log, None).await;
        assert!(log.to_string().contains("kernel.sensitive_data_read"), "{log}");

        let record = format!("/api/v1/kernel/records/notes.note/{id}/activity");
        let listing = format!("{shares}?object_kind=notes.note&object_id={id}");
        let plain = ["notes.note_updated", "notes.note_created"];
        let full = [
            "kernel.share_granted",
            "kernel.share_revoked",
            "notes.note_updated",
            "kernel.share_granted",
            "notes.note_created",
        ];
        for (who, manages) in [
            ("admin", true),
            ("writes_all", true),
            ("reader", false),
            ("writes_north", false),
            ("stale", false),
        ] {
            let (status, _) = call(&app, who, "GET", &listing, None).await;
            assert_eq!(status == StatusCode::OK, manages, "{who}");
            let expected: &[&str] = if manages { &full } else { &plain };
            // Từng trang một dòng: trang nào cũng đầy, tổng đúng bằng số dòng người đó thấy.
            let mut seen = Vec::new();
            let mut uri = format!("{record}?limit=1&count=true");
            loop {
                let (status, page) = call(&app, who, "GET", &uri, None).await;
                assert_eq!(status, StatusCode::OK, "{who}: {page}");
                if seen.is_empty() {
                    assert_eq!(page["pagination"]["total"], expected.len(), "{who}: {page}");
                }
                assert_eq!(page["data"].as_array().unwrap().len(), 1, "{who}: {page}");
                seen.push(page["data"][0]["action"].as_str().unwrap().to_owned());
                let Some(next) = page["pagination"]["next_cursor"].as_str() else { break };
                uri = format!("{record}?limit=1&cursor={next}");
            }
            assert_eq!(seen, expected, "{who}");

            let (_, oldest) = call(&app, who, "GET", &format!("{record}?order=asc"), None).await;
            let oldest = oldest["data"].as_array().unwrap().iter().rev();
            assert!(oldest.map(|line| line["action"].as_str().unwrap()).eq(seen.iter()), "{who}");

            // Tool MCP đi cùng đường.
            let mcp = app.mcp(who).await.unwrap();
            let input = json!({"kind": "notes.note", "id": id});
            let tool = autoxide_testkit::tool("kernel.get_record_activity", input);
            let answer = mcp.call_tool(tool).await.unwrap().structured_content.unwrap();
            assert_eq!(answer["data"].as_array().unwrap().len(), expected.len(), "{who}");
            mcp.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}
