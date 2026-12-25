//! Che tiêu đề / nội dung ghi chú (`notes.read_personal`): người chỉ tới ghi chú của người khác qua PHẠM VI thấy bản che;
//! chủ và người được chia sẻ luôn thấy đủ. REST, MCP, thùng rác, luồng đồng bộ, lỗi 412 và `q` / `sort=title` cùng một
//! luật. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: &str = "notes.read";
const WRITE: &str = "notes.write";
const PERSONAL: &str = "notes.read_personal";
const MASK: &str = "•••";

/// Người dùng: `ada` chủ ghi chú ở nút A; `boss` đọc cả nhánh A nhưng thiếu `notes.read_personal`; `auditor` như `boss`
/// nhưng có quyền; `viewer` chỉ đọc ghi chú của mình (nút B) và được `ada` chia sẻ; `cara` như `boss`, có thêm một ghi
/// chú ở nút B của `dan` chia sẻ cho cô.
const ADA: u128 = 1;
const BOSS: u128 = 2;
const VIEWER: u128 = 4;
const CARA: u128 = 5;
const DAN: u128 = 6;

fn member(user: u128, org: OrgId, grants: &[(&str, Scope)]) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(user),
        grants.iter().map(|(name, scope)| ((*name).to_owned(), Grant::new(org, *scope))),
    )
}

async fn app(test: &TestDatabase) -> (TestApp, OrgId, OrgId) {
    let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
    let full = [(READ, Scope::Subtree), (WRITE, Scope::Subtree)];
    let with_personal =
        [(READ, Scope::Subtree), (WRITE, Scope::Subtree), (PERSONAL, Scope::Subtree)];
    let app = TestApp::builder(test)
        .principal("ada", member(ADA, a, &full))
        .principal("boss", member(BOSS, a, &full))
        .principal("auditor", member(3, a, &with_personal))
        .principal("viewer", member(VIEWER, b, &[(READ, Scope::Own), (WRITE, Scope::Own)]))
        .principal("cara", member(CARA, a, &full))
        .principal("dan", member(DAN, b, &full))
        .member("flags", 7, root_of(DEFAULT_TENANT), &[("kernel.flags.manage", Scope::Tenant)])
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, a, b)
}

async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut request =
        app.request(Method::from_name(method).unwrap(), &format!("/api/v1{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let etag = answer.header("etag").to_owned();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), json, etag)
}

async fn create(app: &TestApp, who: &str, org: OrgId, title: &str, body: &str) -> String {
    let input = json!({"title": title, "body": body, "org_id": org.as_uuid()});
    let (status, created, _) = call(app, "POST", "/notes", who, Some(input)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// `(title, body)` của ghi chú `id` trong thân trả về.
fn texts(note: &Value) -> (&str, &str) {
    (note["title"].as_str().unwrap(), note["body"].as_str().unwrap())
}

async fn get(app: &TestApp, who: &str, id: &str) -> (Value, String) {
    let (status, got, etag) = call(app, "GET", &format!("/notes/{id}"), who, None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    (got["data"].clone(), etag)
}

async fn share_with(app: &TestApp, id: &str, user: u128) {
    let input = json!({
        "object_kind": "notes.note", "object_id": id, "subject_kind": "user",
        "subject_id": Uuid::from_u128(user), "relation": "viewer",
    });
    let (status, shared, _) = call(app, "POST", "/kernel/shares", "ada", Some(input)).await;
    assert_eq!(status, StatusCode::CREATED, "{shared}");
}

/// Đọc một ghi chú: chủ và người có `notes.read_personal` thấy đủ; người chỉ có phạm vi thấy bản che, `ETag` riêng.
#[tokio::test]
async fn doc_mot_ghi_chu_che_theo_nguon_quyen_doc() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "kế hoạch", "nội dung riêng").await;
        let own = create(&app, "boss", a, "của sếp", "việc của sếp").await;

        let (note, plain_etag) = get(&app, "ada", &id).await;
        assert_eq!(texts(&note), ("kế hoạch", "nội dung riêng"));
        assert!(!plain_etag.contains("masked"), "{plain_etag}");
        // Có `notes.read_personal`: đủ.
        assert_eq!(texts(&get(&app, "auditor", &id).await.0), ("kế hoạch", "nội dung riêng"));
        // Chỉ phạm vi: che, ETag khác nhưng vẫn là cùng phiên bản.
        let (masked, masked_etag) = get(&app, "boss", &id).await;
        assert_eq!(texts(&masked), (MASK, MASK));
        assert_eq!(masked["id"], note["id"]);
        assert_eq!(masked["version"], note["version"]);
        assert_eq!(masked_etag, format!("\"{}-masked\"", note["version"].as_str().unwrap()));
        // Ghi chú của chính mình: không che dù thiếu quyền.
        assert_eq!(texts(&get(&app, "boss", &own).await.0), ("của sếp", "việc của sếp"));

        // Người được chia sẻ (không có phạm vi tới nút A): đủ.
        share_with(&app, &id, VIEWER).await;
        let (viewed, etag) = get(&app, "viewer", &id).await;
        assert_eq!(texts(&viewed), ("kế hoạch", "nội dung riêng"));
        assert!(!etag.contains("masked"), "{etag}");

        // MCP đi qua cùng service.
        let boss = crate::tests::mcp(&app, "boss").await;
        let answer = boss.call_tool(tool("notes.get_note", json!({"id": id}))).await.unwrap();
        let content = answer.structured_content.unwrap();
        assert_eq!(texts(&content["data"]), (MASK, MASK), "{content}");
        boss.cancel().await.unwrap();
        let viewer = crate::tests::mcp(&app, "viewer").await;
        let answer = viewer.call_tool(tool("notes.get_note", json!({"id": id}))).await.unwrap();
        let content = answer.structured_content.unwrap();
        assert_eq!(texts(&content["data"]), ("kế hoạch", "nội dung riêng"), "{content}");
        viewer.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Một trang trộn đủ ba nguồn: ghi chú của mình, ghi chú qua phạm vi (che), ghi chú được chia sẻ (đủ). Danh sách, thùng
/// rác, luồng đồng bộ và tool MCP cùng cho kết quả đó.
#[tokio::test]
async fn trang_tron_chu_pham_vi_va_chia_se() {
    TestDatabase::run(async |test| {
        let (app, a, b) = app(test).await;
        let mine = create(&app, "cara", a, "của cara", "mình viết").await;
        let by_scope = create(&app, "ada", a, "của ada", "ada viết").await;
        let shared = create(&app, "dan", b, "của dan", "dan viết").await;
        let (status, _, _) = call(
            &app,
            "POST",
            "/kernel/shares",
            "dan",
            Some(json!({
                "object_kind": "notes.note", "object_id": shared, "subject_kind": "user",
                "subject_id": Uuid::from_u128(CARA), "relation": "viewer",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        let expect = [
            (mine.as_str(), ("của cara", "mình viết")),
            (by_scope.as_str(), (MASK, MASK)),
            (shared.as_str(), ("của dan", "dan viết")),
        ];
        let check = |page: &Value, what: &str| {
            let rows = page["data"].as_array().unwrap();
            // Luồng đồng bộ cũng xét chia sẻ (`SyncResource::shared_as`): cùng ba dòng như danh sách.
            assert_eq!(rows.len(), expect.len(), "{what}: {page}");
            for (id, want) in expect.iter().map(|(id, want)| (*id, *want)) {
                let row =
                    rows.iter().find(|row| row["id"] == id).unwrap_or_else(|| panic!("{what}"));
                assert_eq!(texts(row), want, "{what}");
            }
        };
        let (status, page, _) = call(&app, "GET", "/notes", "cara", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        check(&page, "list");

        let cara = crate::tests::mcp(&app, "cara").await;
        let answer = cara.call_tool(tool("notes.list_notes", json!({}))).await.unwrap();
        check(&answer.structured_content.unwrap(), "mcp list");
        cara.cancel().await.unwrap();

        // Luồng đồng bộ (`changes`): bản che cho ghi chú qua phạm vi.
        let (status, changes, _) = call(&app, "GET", "/notes/changes", "cara", None).await;
        assert_eq!(status, StatusCode::OK, "{changes}");
        let data: Vec<Value> = changes["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|change| change["data"].clone())
            .collect();
        check(&json!({ "data": data }), "changes");

        // Thùng rác: ghi chú nào bị xoá cũng che như khi đọc.
        for (who, id) in [("cara", &mine), ("ada", &by_scope), ("dan", &shared)] {
            let (status, _, _) = call(&app, "DELETE", &format!("/notes/{id}"), who, None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        let (status, trash, _) = call(&app, "GET", "/notes/trash", "cara", None).await;
        assert_eq!(status, StatusCode::OK, "{trash}");
        let notes: Vec<Value> =
            trash["data"].as_array().unwrap().iter().map(|row| row["note"].clone()).collect();
        // `dan` xoá ghi chú đã chia sẻ cho `cara`: chia sẻ không mở thùng rác, chỉ còn ghi chú trong phạm vi.
        assert_eq!(notes.len(), 2, "{trash}");
        for (id, want) in &expect[..2] {
            let row = notes.iter().find(|row| row["id"] == *id).unwrap();
            assert_eq!(texts(row), *want, "trash");
        }
    })
    .await
    .unwrap();
}

/// `q` và `sort=title` làm lộ tiêu đề nên chỉ chạy trên ghi chú của chính mình khi thiếu `notes.read_personal`.
#[tokio::test]
async fn tim_va_sap_theo_tieu_de_can_quyen() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        create(&app, "ada", a, "bí mật của ada", "").await;
        create(&app, "boss", a, "bí mật của sếp", "").await;
        let titles = async |who: &str, query: &str| -> Vec<String> {
            let (status, page, _) = call(&app, "GET", &format!("/notes{query}"), who, None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let mut titles: Vec<String> = page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|note| note["title"].as_str().unwrap().to_owned())
                .collect();
            titles.sort();
            titles
        };
        // Tìm chữ chỉ có trong tiêu đề của người khác: không thấy gì, và không thấy kết quả "ẩn" nào.
        assert_eq!(titles("boss", "?q=ada").await, Vec::<String>::new());
        assert_eq!(titles("boss", "?q=m%E1%BA%ADt").await, ["bí mật của sếp"]);
        assert_eq!(titles("boss", "?sort=title").await, ["bí mật của sếp"]);
        // Không `q` / `sort=title`: thấy cả hai, tiêu đề người khác đã che.
        assert_eq!(titles("boss", "").await, ["bí mật của sếp", MASK]);
        // Có quyền: như bình thường.
        assert_eq!(titles("auditor", "?q=ada").await, ["bí mật của ada"]);
        assert_eq!(titles("auditor", "?sort=title").await.len(), 2);
        // `count=true` không đếm ghi chú ngoài phạm vi tìm.
        let (_, page, _) = call(&app, "GET", "/notes?q=ada&count=true", "boss", None).await;
        assert_eq!(page["pagination"]["total"], 0, "{page}");
    })
    .await
    .unwrap();
}

/// Sửa ghi chú của người khác qua phạm vi: bản trả về che, `ETag` riêng; lỗi 412 mang bản hiện tại cũng che.
#[tokio::test]
async fn sua_qua_pham_vi_tra_ban_che_ca_o_loi_412() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "của ada", "nội dung").await;
        let (status, edited, etag) =
            call(&app, "PATCH", &format!("/notes/{id}"), "boss", Some(json!({"body": "sếp sửa"})))
                .await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(texts(&edited["data"]), (MASK, MASK));
        assert!(etag.ends_with("-masked\""), "{etag}");
        // Chủ thấy đúng nội dung vừa được sửa.
        assert_eq!(texts(&get(&app, "ada", &id).await.0), ("của ada", "sếp sửa"));

        // `If-Match` cũ: 412, `current` che cho `boss`, đủ cho `ada`.
        let stale = |who: &'static str| {
            let app = &app;
            let id = &id;
            async move {
                let answer = app
                    .request(Method::PATCH, &format!("/api/v1/notes/{id}"))
                    .token(who)
                    .header("if-match", "\"1\"")
                    .json(json!({"body": "x"}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status_code(), StatusCode::PRECONDITION_FAILED);
                answer.json()
            }
        };
        let boss = stale("boss").await;
        assert_eq!(texts(&boss["current"]), (MASK, MASK), "{boss}");
        let ada = stale("ada").await;
        assert_eq!(texts(&ada["current"]), ("của ada", "sếp sửa"), "{ada}");

        // Khôi phục từ thùng rác cũng che cho người chỉ có phạm vi; trong thùng rác thì chia sẻ cũng không bỏ che.
        share_with(&app, &id, CARA).await;
        assert_eq!(texts(&get(&app, "cara", &id).await.0), ("của ada", "sếp sửa"));
        let (status, _, _) = call(&app, "DELETE", &format!("/notes/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, trash, _) = call(&app, "GET", "/notes/trash", "cara", None).await;
        assert_eq!(texts(&trash["data"][0]["note"]), (MASK, MASK), "{trash}");
        let (status, restored, _) =
            call(&app, "POST", &format!("/notes/{id}/restore"), "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        assert_eq!(texts(&restored["data"]), (MASK, MASK));
    })
    .await
    .unwrap();
}

/// Số từ / ký tự suy ra từ nội dung nên cũng cần `notes.read_personal` với ghi chú của người khác.
#[tokio::test]
async fn thong_ke_ghi_chu_nguoi_khac_can_quyen() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "của ada", "một hai ba").await;
        let flag = app
            .request(Method::PUT, "/api/v1/kernel/flags/notes.stats/tenant")
            .token("flags")
            .json(json!({"enabled": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(flag.status_code(), StatusCode::OK, "{}", flag.text());
        let (status, mine, _) = call(&app, "GET", &format!("/notes/{id}/stats"), "ada", None).await;
        assert_eq!(status, StatusCode::OK, "{mine}");
        let (status, refused, _) =
            call(&app, "GET", &format!("/notes/{id}/stats"), "boss", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let (status, allowed, _) =
            call(&app, "GET", &format!("/notes/{id}/stats"), "auditor", None).await;
        assert_eq!(status, StatusCode::OK, "{allowed}");
    })
    .await
    .unwrap();
}

/// Khôi phục ghi chú của người khác khi tên đã bị ghi chú sống của chủ lấy: lỗi 409 không mang tiêu đề thật.
#[tokio::test]
async fn khoi_phuc_trung_ten_khong_lo_tieu_de() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "lương tháng 12", "").await;
        let (status, _, _) = call(&app, "DELETE", &format!("/notes/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        create(&app, "ada", a, "lương tháng 12", "").await;
        let (status, refused, _) =
            call(&app, "POST", &format!("/notes/{id}/restore"), "boss", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert!(!refused.to_string().contains("lương"), "{refused}");
        // Chủ thì thấy tên của mình.
        let (status, refused, _) =
            call(&app, "POST", &format!("/notes/{id}/restore"), "ada", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert!(refused.to_string().contains("lương tháng 12"), "{refused}");
    })
    .await
    .unwrap();
}

/// Vừa có phạm vi vừa được chia sẻ: chia sẻ thắng (chủ đã chọn mở cho người đó), nên thấy đủ — cả khi đọc một ghi chú
/// lẫn trong danh sách; ghi chú khác chỉ tới qua phạm vi vẫn che.
#[tokio::test]
async fn pham_vi_va_chia_se_cung_luc_thay_du() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "của ada", "riêng").await;
        let other = create(&app, "ada", a, "chưa chia", "kín").await;
        share_with(&app, &id, BOSS).await;
        assert_eq!(texts(&get(&app, "boss", &id).await.0), ("của ada", "riêng"));
        assert_eq!(texts(&get(&app, "boss", &other).await.0), (MASK, MASK));
        let (status, page, _) = call(&app, "GET", "/notes?limit=50", "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let find = |wanted: &str| {
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|note| note["id"] == wanted)
                .cloned()
                .unwrap()
        };
        assert_eq!(texts(&find(&id)), ("của ada", "riêng"));
        assert_eq!(texts(&find(&other)), (MASK, MASK));
    })
    .await
    .unwrap();
}

/// Chia sẻ ghi chú không phải của mình đòi `notes.read_personal` (người chỉ thấy bản che không trao bản đủ cho người khác);
/// chủ luôn chia được.
#[tokio::test]
async fn chia_se_ghi_chu_nguoi_khac_can_quyen() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "của ada", "riêng").await;
        let try_share = async |who: &str| {
            let input = json!({
                "object_kind": "notes.note", "object_id": id, "subject_kind": "user",
                "subject_id": Uuid::from_u128(VIEWER), "relation": "viewer",
            });
            let (status, body, _) = call(&app, "POST", "/kernel/shares", who, Some(input)).await;
            (status, body)
        };
        let (status, refused) = try_share("boss").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "kernel.share_guard_missing");
        // Người nhận chưa được trao gì: vẫn không thấy ghi chú.
        let (status, _, _) = call(&app, "GET", &format!("/notes/{id}"), "viewer", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(try_share("auditor").await.0, StatusCode::CREATED);
        assert_eq!(try_share("ada").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// GraphQL (`/api/v1/graphql`) chạy chính handler REST nên cùng luật che: người đọc qua phạm vi thiếu
/// `notes.read_personal` thấy bản che ở cả danh sách lẫn một ghi chú; chủ, người có quyền và người được chia sẻ thấy đủ.
#[tokio::test]
async fn graphql_che_nhu_rest() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "kế hoạch", "nội dung riêng").await;
        share_with(&app, &id, VIEWER).await;
        let query = format!(
            "{{ notes_list_notes(first: 50) {{ nodes {{ id title body }} }} \
               notes_get_note(id: \"{id}\") {{ id title body }} }}"
        );
        let ask = async |who: &str| -> Value {
            let answer = app
                .post("/api/v1/graphql")
                .token(who)
                .without_idempotency_key()
                .json(json!({"query": query}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            let body = answer.json();
            assert!(body.get("errors").is_none(), "{who}: {body}");
            body["data"].clone()
        };
        for (who, want) in [
            ("boss", (MASK, MASK)),
            ("ada", ("kế hoạch", "nội dung riêng")),
            ("auditor", ("kế hoạch", "nội dung riêng")),
            ("viewer", ("kế hoạch", "nội dung riêng")),
        ] {
            let data = ask(who).await;
            let nodes = data["notes_list_notes"]["nodes"].as_array().unwrap();
            let listed = nodes.iter().find(|node| node["id"] == id.as_str());
            let listed = listed.unwrap_or_else(|| panic!("{who}: {data}"));
            assert_eq!(texts(listed), want, "{who} list: {data}");
            assert_eq!(texts(&data["notes_get_note"]), want, "{who} get: {data}");
        }
    })
    .await
    .unwrap();
}

/// Quyết che đọc bản vừa commit: bản sao đọc còn trễ (`freeze_reads`) vẫn thấy chia sẻ cũ, nhưng chia sẻ vừa thu hồi
/// không còn bỏ che — ở danh sách và luồng đồng bộ.
#[tokio::test]
async fn thu_hoi_chia_se_thi_che_ngay_du_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "của ada", "riêng").await;
        share_with(&app, &id, BOSS).await;
        let note_of = |page: &Value| -> Value {
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(
                    |item| {
                        if item["data"].is_object() { item["data"].clone() } else { item.clone() }
                    },
                )
                .find(|note| note["id"] == id.as_str())
                .unwrap()
        };
        let (_, page, _) = call(&app, "GET", "/notes?limit=50", "boss", None).await;
        assert_eq!(texts(&note_of(&page)), ("của ada", "riêng"));

        test.freeze_reads(app.database()).await.unwrap();
        let (status, shares, _) = call(
            &app,
            "GET",
            &format!("/kernel/shares?object_kind=notes.note&object_id={id}"),
            "ada",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{shares}");
        let share = shares["data"][0]["id"].as_str().unwrap().to_owned();
        let (status, revoked, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{share}"), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{revoked}");

        let (status, page, _) = call(&app, "GET", "/notes?limit=50", "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(texts(&note_of(&page)), (MASK, MASK), "list after the share was revoked");
        let (status, changes, _) = call(&app, "GET", "/notes/changes", "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{changes}");
        assert_eq!(texts(&note_of(&changes)), (MASK, MASK), "changes after the share was revoked");
    })
    .await
    .unwrap();
}

/// Phạm vi + chia sẻ đã hết hạn: vẫn che (chia sẻ hết hạn không tính).
#[tokio::test]
async fn pham_vi_va_chia_se_het_han_van_che() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let (app, a, _) = app(test).await;
        let id = create(&app, "ada", a, "của ada", "riêng").await;
        let now = autoxide_kernel::time::Timestamp::now();
        let tx = app.default_tenant().db().begin_write().await.unwrap();
        tx.sql(
            "INSERT INTO kernel_shares (id, tenant_id, object_kind, object_id, subject_kind, subject_id, relation, \
             expires_at, granted_by, created_at) VALUES (:share, :tenant, 'notes.note', :object, 'user', :boss, \
             'viewer', :expired, :ada, :now)",
        )
        .bind("share", Uuid::now_v7())
        .bind("object", id.parse::<Uuid>().unwrap())
        .bind("boss", Uuid::from_u128(BOSS))
        .bind("ada", Uuid::from_u128(ADA))
        .bind("expired", "2020-01-01T00:00:00Z".parse::<autoxide_kernel::time::Timestamp>().unwrap())
        .bind("now", now)
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(texts(&get(&app, "boss", &id).await.0), (MASK, MASK));
        let (_, page, _) = call(&app, "GET", "/notes?limit=50", "boss", None).await;
        let note = page["data"].as_array().unwrap().iter().find(|note| note["id"] == id.as_str()).unwrap();
        assert_eq!(texts(note), (MASK, MASK));
        // Đối chứng: cùng dòng ấy còn hạn thì mở bản đủ — dòng viết tay là một chia sẻ thật.
        let tx = app.default_tenant().db().begin_write().await.unwrap();
        tx.sql("UPDATE kernel_shares SET expires_at = :later WHERE tenant_id = :tenant AND object_id = :object")
            .bind("later", "2999-01-01T00:00:00Z".parse::<autoxide_kernel::time::Timestamp>().unwrap())
            .bind("object", id.parse::<Uuid>().unwrap())
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(texts(&get(&app, "boss", &id).await.0), ("của ada", "riêng"));
    })
    .await
    .unwrap();
}
