//! Test của module mẫu, trên database gate đang chọn (gate chạy cả SQLite và Postgres).
//! `TestApp` của testkit dựng module như binary dựng: migration → start → route + tool → lớp
//! HTTP của kernel; gọi qua REST và qua client MCP thật.

use std::sync::Arc;

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::database::Database;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Notes;
use crate::service::{NewNote, NoteChanges};
use autoxide_kernel::unstable::db::SqlQueries as _;

/// Hai người dùng: `ada` đọc và ghi được, `bob` chỉ đọc được.
pub(crate) const ADA: Uuid = Uuid::from_u128(0xada);
pub(crate) const BOB: Uuid = Uuid::from_u128(0xb0b);

/// Ghi chú cá nhân: `notes.*` với độ sâu `own` (ở nút gốc) — mỗi người chỉ thấy ghi chú của
/// mình.
pub(crate) fn own(user: Uuid) -> Principal {
    let root = root_of(DEFAULT_TENANT);
    Principal::with_grants(
        user,
        ["notes.read", "notes.write"].map(|name| (name.to_owned(), Grant::new(root, Scope::Own))),
    )
}

pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    let root = root_of(DEFAULT_TENANT);
    TestApp::builder(test)
        .member("ada", 0xada, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
        .member("bob", 0xb0b, root, &[("notes.read", Scope::Own)])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Gọi `/api/v1/notes{uri}` bằng tiếng Việt; trả trạng thái và thân JSON.
pub(crate) async fn rest(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app
        .request(method, &format!("/api/v1/notes{uri}"))
        .token(who)
        .header("accept-language", "vi");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

pub(crate) async fn mcp(app: &TestApp, who: &str) -> McpClient {
    app.mcp(who).await.unwrap()
}

pub(crate) async fn events(database: &Database) -> Vec<String> {
    let sql = "SELECT name FROM notes_events ORDER BY id";
    let rows: Vec<(String,)> =
        autoxide_testkit::all_tenants(database).read().sql(sql).all().await.unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

/// Payload event chỉ có id + nút; không có tiêu đề hay thân ghi chú (event đi vào audit và webhook). Trên cả hai database.
#[tokio::test]
async fn payload_event_khong_chua_noi_dung_ghi_chu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"title": "Secret plan", "body": "Hidden text"});
        let (status, created) = rest(&app, "POST", "", "ada", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) =
            rest(&app, "PATCH", &format!("/{id}"), "ada", Some(json!({"body": "Changed"}))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = rest(&app, "DELETE", &format!("/{id}"), "ada", None).await;
        assert!(status.is_success(), "{status}");

        let sql = "SELECT payload FROM notes_events ORDER BY id";
        let rows: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        assert_eq!(rows.len(), 3);
        for (payload,) in rows {
            for secret in ["Secret plan", "Hidden text", "Changed", "\"title\"", "\"body\""] {
                assert!(!payload.contains(secret), "payload mang nội dung: {payload}");
            }
            let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
            let side = value.get("after").or(value.get("before")).unwrap();
            assert_eq!(side["id"], id.as_str());
        }
    })
    .await
    .unwrap();
}

/// Mọi event của notes khai schema payload (hợp đồng ở `docs/events.json`), schema không có trường nội dung.
#[test]
fn event_notes_cong_bo_schema_khong_co_noi_dung() {
    for info in crate::events::all() {
        let schema =
            info.payload_schema().unwrap_or_else(|| panic!("{} thiếu schema", info.name()));
        // Mỗi bên (`before` / `after`) chỉ có đúng hai trường: id và nút.
        let defs = &schema["$defs"]["Change_NoteRef"]["properties"];
        for side in ["before", "after"] {
            let mut fields: Vec<&String> =
                defs[side]["properties"].as_object().unwrap().keys().collect();
            fields.sort();
            assert_eq!(fields, ["id", "org_id"], "{}", info.name());
        }
        assert!(info.personal_permission().is_none(), "{}", info.name());
    }
}

/// REST và MCP gọi cùng service: ghi bằng đường này, đọc được bằng đường kia.
#[tokio::test]
async fn rest_va_mcp_dung_chung_service() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = mcp(&app, "ada").await;

        let body = json!({"title": "Shopping", "body": "Milk"});
        let (status, created) = rest(&app, "POST", "", "ada", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let listed = ada.call_tool(tool("notes.list_notes", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        // Cùng hình dạng với REST: `data` + `pagination`, không lồng thêm.
        assert_eq!(listed["data"][0]["id"], created["data"]["id"]);
        assert!(listed["pagination"].is_object(), "{listed}");

        let made = ada.call_tool(tool("notes.create_note", json!({"title": "Ideas"}))).await;
        let made = made.unwrap().structured_content.unwrap();
        let id = made["data"]["id"].as_str().unwrap();
        let (status, got) = rest(&app, "GET", &format!("/{id}"), "ada", None).await;
        assert_eq!((status, got["data"]["title"].as_str()), (StatusCode::OK, Some("Ideas")));

        // Cùng lỗi, cùng mã, qua cả hai đường.
        let taken = ada.call_tool(tool("notes.create_note", json!({"title": "Ideas"}))).await;
        let taken = taken.unwrap();
        assert_eq!(taken.is_error, Some(true));
        assert_eq!(taken.structured_content.unwrap()["code"], "notes.title_taken");
        let (status, problem) =
            rest(&app, "POST", "", "ada", Some(json!({"title": "Ideas"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("notes.title_taken"))
        );
        assert_eq!(problem["detail"], "Bạn đã có một ghi chú tên `Ideas`. Hãy chọn tên khác.");

        let updated =
            ada.call_tool(tool("notes.update_note", json!({"id": id, "body": "More"}))).await;
        assert_eq!(updated.unwrap().structured_content.unwrap()["data"]["body"], "More");
        let deleted = ada.call_tool(tool("notes.delete_note", json!({"id": id}))).await.unwrap();
        assert_eq!(deleted.is_error, Some(false));
        let (status, _) = rest(&app, "GET", &format!("/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Mỗi lệnh ghi thành công đúng một event (audit log đọc từ đây).
        assert_eq!(
            events(app.database()).await,
            [
                "notes.note_created",
                "notes.note_created",
                "notes.note_updated",
                "notes.note_deleted"
            ]
        );
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Người chỉ có `notes.read`: không thấy tool ghi, REST ghi bị 403; không thấy ghi chú
/// của người khác.
#[tokio::test]
async fn permission_va_du_lieu_rieng_tung_nguoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) = rest(&app, "POST", "", "ada", Some(json!({"title": "Mine"}))).await;
        let id = created["data"]["id"].as_str().unwrap();

        let bob = mcp(&app, "bob").await;
        let tools = bob.list_all_tools().await.unwrap();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(
            names,
            [
                "kernel.navigation",
                "kernel.get_record_activity",
                "kernel.list_record_types",
                "kernel.list_work",
                "kernel.count_work",
                "kernel.find_records",
                "kernel.list_figures",
                "kernel.current_tenant",
                "kernel.list_my_feature_flags",
                "kernel.list_importers",
                "kernel.download_import_template",
                "kernel.create_import",
                "kernel.list_imports",
                "kernel.get_import",
                "kernel.cancel_import",
                "kernel.list_import_errors",
                "kernel.list_exporters",
                "kernel.create_export",
                "kernel.list_exports",
                "kernel.get_export",
                "kernel.download_export",
                "kernel.delete_export",
                "kernel.list_jobs",
                "kernel.get_job",
                "kernel.list_approvals",
                "kernel.get_approval",
                "kernel.decide_approval",
                "kernel.list_share_kinds",
                "kernel.list_shares",
                "kernel.share_record",
                "kernel.revoke_share",
                "notes.list_notes",
                "notes.get_note",
                "notes.get_note_stats",
                "notes.list_trashed_notes"
            ]
        );
        let (status, problem) = rest(&app, "POST", "", "bob", Some(json!({"title": "x"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied"))
        );

        let (status, _) = rest(&app, "GET", &format!("/{id}"), "bob", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let theirs = bob.call_tool(tool("notes.get_note", json!({"id": id}))).await.unwrap();
        assert_eq!(theirs.structured_content.unwrap()["code"], "notes.note_not_found");
        let (_, listed) = rest(&app, "GET", "", "bob", None).await;
        assert_eq!(listed["data"], json!([]));
        bob.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// `AUTOXIDE_NOTES_BODY_MAX_CHARS` hạ giới hạn nội dung: tạo và sửa qua REST, tạo qua MCP đều bị chặn ở đúng mức,
/// câu lỗi mang số đã đặt (không phải số mặc định).
#[tokio::test]
async fn gioi_han_noi_dung_theo_cau_hinh() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .member(
                "ada",
                0xada,
                root_of(DEFAULT_TENANT),
                &[("notes.read", Scope::Own), ("notes.write", Scope::Own)],
            )
            .setting("AUTOXIDE_NOTES_BODY_MAX_CHARS", "20")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        // Đúng 20 ký tự (tính theo ký tự, không theo byte) thì qua; 21 thì bị chặn.
        let (status, created) =
            rest(&app, "POST", "", "ada", Some(json!({"title": "vừa đủ", "body": "ế".repeat(20)})))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let (status, problem) = rest(
            &app,
            "POST",
            "",
            "ada",
            Some(json!({"title": "quá dài", "body": "ế".repeat(21)})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "body");
        assert_eq!(problem["errors"][0]["detail"], "phải dài tối đa 20 ký tự", "{problem}");
        let id = created["data"]["id"].as_str().unwrap();
        let (status, problem) =
            rest(&app, "PATCH", &format!("/{id}"), "ada", Some(json!({"body": "x".repeat(21)})))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "body");
        let ada = mcp(&app, "ada").await;
        let invalid = ada
            .call_tool(tool("notes.create_note", json!({"title": "mcp", "body": "x".repeat(21)})))
            .await;
        let invalid = invalid.unwrap().structured_content.unwrap();
        assert_eq!(invalid["errors"][0]["field"], "body", "{invalid}");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kiem_dau_vao_nhu_nhau_o_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = mcp(&app, "ada").await;
        let long = "x".repeat(201);

        let (status, problem) = rest(&app, "POST", "", "ada", Some(json!({"title": long}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"][0]["field"], "title");
        // Câu của từng ô cũng theo `Accept-Language`.
        assert_eq!(
            problem["errors"][0]["detail"],
            "phải dài 1 đến 200 ký tự, không chỉ có khoảng trắng"
        );
        let invalid = ada.call_tool(tool("notes.create_note", json!({"title": long}))).await;
        let invalid = invalid.unwrap().structured_content.unwrap();
        assert_eq!(
            (invalid["code"].as_str(), invalid["errors"][0]["field"].as_str()),
            (Some("validation_failed"), Some("title"))
        );
        let blank = ada.call_tool(tool("notes.create_note", json!({"title": "   "}))).await;
        assert_eq!(blank.unwrap().structured_content.unwrap()["code"], "validation_failed");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Thiếu tiêu đề và client hiện được form (elicitation): máy chủ hỏi người dùng (`input_required`), lần gọi lại
/// mang câu trả lời thì tạo ghi chú; người dùng từ chối thì tool không chạy. Client không hỏi được thì lỗi kiểm
/// đầu vào như REST.
#[tokio::test]
async fn thieu_tieu_de_thi_hoi_lai_nguoi_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = mcp(&app, "ada").await.with_client_capabilities(json!({"elicitation": {}}));
        let asked = ada
            .request("tools/call", json!({"name": "notes.create_note", "arguments": {"body": "x"}}))
            .await
            .unwrap();
        assert_eq!(asked["resultType"], "input_required", "{asked}");
        let form = &asked["inputRequests"]["missing_input"];
        assert_eq!(form["method"], "elicitation/create");
        assert_eq!(form["params"]["mode"], "form");
        assert_eq!(form["params"]["requestedSchema"]["required"], json!(["title"]));
        assert_eq!(form["params"]["requestedSchema"]["properties"]["title"]["type"], "string");

        let retry = |action: Value| {
            json!({
                "name": "notes.create_note",
                "arguments": {"body": "x"},
                "inputResponses": {"missing_input": action},
            })
        };
        let created = ada
            .request(
                "tools/call",
                retry(json!({"action": "accept", "content": {"title": "Asked"}})),
            )
            .await
            .unwrap();
        assert_eq!(created["structuredContent"]["data"]["title"], "Asked", "{created}");
        let declined =
            ada.request("tools/call", retry(json!({"action": "decline"}))).await.unwrap();
        assert_eq!(declined["isError"], true);
        let body: Value =
            serde_json::from_str(declined["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["code"], "input_declined");
        // Trả lời mà vẫn thiếu: hỏi lại.
        let again = ada
            .request("tools/call", retry(json!({"action": "accept", "content": {}})))
            .await
            .unwrap();
        assert_eq!(again["resultType"], "input_required");

        // Client không khai elicitation: lỗi kiểm đầu vào như trước.
        let plain = mcp(&app, "ada").await;
        let invalid =
            plain.call_tool(tool("notes.create_note", json!({"body": "x"}))).await.unwrap();
        assert_eq!(invalid.structured_content.unwrap()["code"], "validation_failed");
    })
    .await
    .unwrap();
}

/// Cùng một người tạo cùng một tên từ nhiều request cùng lúc: đúng một cái thành công
/// (index unique quyết) — trên cả hai database.
#[tokio::test]
async fn tao_trung_ten_dong_thoi_chi_mot_thanh_cong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let service = crate::service::NoteService::new(
            autoxide_kernel::event::Outbox::standalone("notes", crate::events::all()),
            Default::default(),
            autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
            autoxide_kernel::db::trash::Trash::standalone(),
        );
        let service = Arc::new(service);

        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let service = service.clone();
                let tenant = tenant.clone();
                tokio::spawn(async move {
                    let input =
                        NewNote { title: "Same".to_owned(), body: String::new(), org_id: None };
                    service.create(&tenant, &own(ADA), input).await
                })
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(_) => created += 1,
                Err(error) => assert_eq!(error.code(), "notes.title_taken", "{error:?}"),
            }
        }
        assert_eq!(created, 1);

        // Người khác dùng cùng tên được; đổi tên trùng thì bị chặn.
        let other = NewNote { title: "Same".to_owned(), body: String::new(), org_id: None };
        service.create(&tenant, &own(BOB), other).await.unwrap();
        let second = NewNote { title: "Second".to_owned(), body: String::new(), org_id: None };
        let second = service.create(&tenant, &own(ADA), second).await.unwrap();
        let rename = NoteChanges { title: Some("Same".to_owned()), body: None };
        let taken = service.update(&tenant, &own(ADA), second.id, rename, None).await.unwrap_err();
        assert_eq!(taken.code(), "notes.title_taken");
    })
    .await
    .unwrap();
}

/// Module khác tra ghi chú qua trait công bố, không đọc bảng của `notes`.
#[tokio::test]
async fn module_khac_dung_trait_cong_bo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) = rest(&app, "POST", "", "ada", Some(json!({"title": "Shared"}))).await;
        let id: Uuid = created["data"]["id"].as_str().unwrap().parse().unwrap();

        let notes = app.modules().api::<dyn Notes>().unwrap();

        let found = notes.find(&app.default_tenant(), id).await.unwrap().unwrap();
        assert_eq!((found.owner_id, found.title.as_str()), (ADA, "Shared"));
        assert!(notes.find(&app.default_tenant(), Uuid::now_v7()).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

/// Tài liệu OpenAPI của module đạt luật của kernel (mỗi endpoint đủ mô tả để gọi đúng
/// mà không đọc mã nguồn) — như gate kiểm cho các module đã đăng ký.
#[tokio::test]
async fn tai_lieu_openapi_du_mo_ta() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        assert_eq!(autoxide_kernel::unstable::http::lint(app.openapi()), Vec::<String>::new());
        assert!(app.openapi().has_path("/api/v1/notes/{id}"));
    })
    .await
    .unwrap();
}

/// Xuất dữ liệu cá nhân có ghi chú của người dùng; tài khoản bị xoá thì ghi chú của
/// người đó bị xoá theo (nhận lại event cũng không sao) — trên cả hai database.
#[tokio::test]
async fn xuat_du_lieu_va_xoa_theo_tai_khoan() {
    use autoxide_kernel::event::{Delivered, EventHandler, Outbox};

    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for (who, title) in [("ada", "one"), ("ada", "two"), ("bob", "three")] {
            let body = json!({"title": title, "body": "…"});
            let (status, _) = rest(&app, "POST", "", who, Some(body)).await;
            // bob chỉ đọc được: tạo ghi chú cho bob thẳng qua service.
            if who == "bob" {
                assert_eq!(status, StatusCode::FORBIDDEN);
                let service = crate::service::NoteService::new(
                    Outbox::standalone("notes", crate::events::all()),
                    Default::default(),
                    autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
                    autoxide_kernel::db::trash::Trash::standalone(),
                );
                let note = NewNote { title: title.to_owned(), body: String::new(), org_id: None };
                service.create(&tenant, &own(BOB), note).await.unwrap();
            } else {
                assert_eq!(status, StatusCode::CREATED);
            }
        }
        // Bộ phát event dựng được dù chưa có module tài khoản nào khai event xoá.
        app.modules().dispatcher().unwrap();

        let exported =
            app.modules().personal_data().export(&app.default_tenant(), ADA).await.unwrap();
        let titles: Vec<_> =
            exported["notes"].as_array().unwrap().iter().map(|n| n["title"].clone()).collect();
        assert_eq!(titles, vec![json!("one"), json!("two")]);

        let service = crate::service::NoteService::new(
            Outbox::standalone("notes", crate::events::all()),
            Default::default(),
            autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
            autoxide_kernel::db::trash::Trash::standalone(),
        );
        let deleted = Delivered::new(
            app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ADA}}),
        );
        assert_eq!(app.people_with_data(&tenant).await.unwrap(), [ADA, BOB]);
        service.handle(&deleted).await.unwrap();
        service.handle(&deleted).await.unwrap();
        assert_eq!(app.people_with_data(&tenant).await.unwrap(), [BOB]);
        let exported =
            app.modules().personal_data().export(&app.default_tenant(), ADA).await.unwrap();
        assert_eq!(exported["notes"], json!([]));
        let exported =
            app.modules().personal_data().export(&app.default_tenant(), BOB).await.unwrap();
        assert_eq!(exported["notes"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Nhiều người cùng sửa một ghi chú với cùng một phiên bản (`If-Match`): đúng một người
/// thành công, những người khác nhận 412 — trên cả hai database.
#[tokio::test]
async fn sua_dong_thoi_cung_phien_ban_chi_mot_nguoi_thang() {
    use autoxide_kernel::event::Outbox;

    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let service = Arc::new(crate::service::NoteService::new(
            Outbox::standalone("notes", crate::events::all()),
            Default::default(),
            autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
            autoxide_kernel::db::trash::Trash::standalone(),
        ));
        let note = NewNote { title: "Shared".to_owned(), body: String::new(), org_id: None };
        let note = service.create(&tenant, &own(ADA), note).await.unwrap();

        let attempts: Vec<_> = (0..8)
            .map(|index| {
                let service = service.clone();
                let tenant = tenant.clone();
                let changes = NoteChanges { title: None, body: Some(format!("edit {index}")) };
                let version = Some(note.updated_at);
                tokio::spawn(async move {
                    service.update(&tenant, &own(ADA), note.id, changes, version).await
                })
            })
            .collect();
        let mut won = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(_) => won += 1,
                Err(error) => assert_eq!(error.code(), "precondition_failed"),
            }
        }
        assert_eq!(won, 1);
    })
    .await
    .unwrap();
}

/// `GET /api/v1/me/permissions`: permission của chính người gọi, mô tả theo
/// `Accept-Language`, kèm mức rủi ro — không cần quyền đọc sổ permission.
#[tokio::test]
async fn permission_cua_toi_kem_mo_ta_va_rui_ro() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let answer =
            app.get("/api/v1/me/permissions").token("bob").header("accept-language", "vi").send();
        let answer = answer.await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(
            answer.json()["data"],
            json!([{"name": "notes.read", "description": "Xem ghi chú trong phạm vi của bạn (độ sâu `own`: chỉ ghi chú của chính bạn).", "risk": "read"}])
        );
        let english = app.get("/api/v1/me/permissions").token("ada").send().await.unwrap();
        let listed = english.json();
        let names: Vec<&str> =
            listed["data"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["notes.read", "notes.write"]);
        assert_eq!(english.json()["data"][1]["description"], "Create, change and delete the notes in your scope (with scope `own`: only your own).");
        let anonymous = app.get("/api/v1/me/permissions").send().await.unwrap();
        assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

/// Module giả cùng tên `notes`, khai record (hay bảng control-plane) lệch với bảng thật mà migration của
/// `notes` dựng.
struct Declares(Vec<autoxide_kernel::db::RecordInfo>, Vec<&'static str>);

impl autoxide_kernel::module::Module for Declares {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "").records(self.0.clone()).control_plane_tables(self.1.clone())
    }
}

/// `notes_note` không có cột `pinned`.
#[derive(autoxide_kernel::db::Record, Debug, Clone)]
#[record(table = "notes_note", scope = tenant)]
struct NoteWithExtra {
    id: Uuid,
    tenant_id: autoxide_kernel::db::TenantKey,
    pinned: bool,
}

/// `notes_note` có `tenant_id` mà record khai `global`: derive không thấy bảng thật, kernel chặn lúc khởi động.
#[derive(autoxide_kernel::db::Record, Debug, Clone)]
#[record(table = "notes_note", scope = global)]
struct NoteAsGlobal {
    id: Uuid,
    title: String,
}

/// Bước đối chiếu lúc khởi động: record khớp bảng thì qua; lệch thì báo đủ chỗ lệch.
#[tokio::test]
async fn record_lech_schema_thi_khong_khoi_dong() {
    use autoxide_kernel::db::RecordInfo;
    use autoxide_kernel::unstable::module::Modules;
    TestDatabase::run(async |test| {
        // `TestApp` đã chạy chính bước này cho record thật của `notes` (`Manifest::records`).
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let wrong = Modules::new(vec![Box::new(Declares(
            vec![RecordInfo::of::<NoteWithExtra>(), RecordInfo::of::<NoteAsGlobal>()],
            Vec::new(),
        ))])
        .unwrap();
        let message = wrong.check_records(app.database()).await.unwrap_err().to_string();
        assert!(message.contains("field `pinned` has no column"), "{message}");
        assert!(message.contains("is `scope = global` but the table has `tenant_id`"), "{message}");
        assert!(message.contains("is not in the module's `control_plane_tables`"), "{message}");
    })
    .await
    .unwrap();
}

/// Module không lách được chốt record `global` bằng bảng control-plane: khai bảng của module khác thì không
/// dựng được `Modules`; khai bảng của khách (có `tenant_id`) là control-plane thì record `global` trên nó vẫn
/// bị chặn lúc khởi động (bảng control-plane có `tenant_id` là hợp lệ, record `global` thì không).
#[tokio::test]
async fn khai_bang_control_plane_khong_lach_duoc_chot_global() {
    use autoxide_kernel::db::RecordInfo;
    use autoxide_kernel::unstable::module::Modules;
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let foreign = Modules::new(vec![Box::new(Declares(Vec::new(), vec!["kernel_tenants"]))]);
        let message = foreign.err().map(|error| error.to_string()).unwrap_or_default();
        assert!(
            message
                .contains("control-plane table `kernel_tenants`, which is not one of its tables"),
            "{message}"
        );
        let bare = Modules::new(vec![Box::new(Declares(Vec::new(), vec!["notes_"]))]);
        assert!(bare.is_err());
        let tenant = Modules::new(vec![Box::new(Declares(
            vec![RecordInfo::of::<NoteAsGlobal>()],
            vec!["notes_note"],
        ))])
        .unwrap();
        let message = tenant.check_records(app.database()).await.unwrap_err().to_string();
        assert!(message.contains("is `scope = global` but the table has `tenant_id`"), "{message}");
        assert!(!message.contains("is not in the module's `control_plane_tables`"), "{message}");
    })
    .await
    .unwrap();
}

/// Hợp đồng OpenAPI của `notes` (path của module và mọi schema chúng trỏ tới) khớp `openapi.json` của module: đổi
/// mô tả một endpoint là đổi hợp đồng, phải sửa file có chủ ý. Bản đầu chụp từ mã viết bằng `#[utoipa::path]` trước khi
/// chuyển sang `#[endpoint]`.
#[tokio::test]
async fn hop_dong_openapi_cua_notes_khop_ban_chup() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let actual = autoxide_testkit::module_openapi(app.openapi(), "notes");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("openapi.json");
        if let Err(problem) = autoxide_testkit::check_openapi_snapshot(&actual, &path) {
            panic!("{problem}");
        }
    })
    .await
    .unwrap();
}
