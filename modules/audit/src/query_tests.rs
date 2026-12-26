//! Test của phần đọc nâng cao: lọc theo khoảng thời gian, `audit.read` theo nhánh của cây tổ chức, xuất file, kiểm
//! chuỗi qua API và che bí mật khi ghi. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, branch_leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::declared_events::Declared;
use crate::recorder::Recorder;

fn recorder(app: &TestApp) -> Recorder {
    let keys = app.api::<autoxide_kernel::unstable::security::DataKeys>().unwrap();
    Recorder::new((*keys).clone())
}

async fn get(app: &TestApp, uri: &str, who: &str) -> (StatusCode, Value) {
    let answer = app.get(uri).token(who).send().await.unwrap();
    let status = answer.status_code();
    let body = answer.body();
    (status, serde_json::from_slice(body).unwrap_or_else(|_| json!(String::from_utf8_lossy(body))))
}

/// Ghi một event `auth.user_updated` về bản ghi ở nút `org` (trong payload), người làm `actor`, lúc `at`.
async fn record(
    app: &TestApp,
    actor: Uuid,
    org: Option<OrgId>,
    at: Timestamp,
    payload: Value,
) -> Uuid {
    let mut payload = payload;
    if let Some(org) = org {
        payload["after"]["org_id"] = json!(org.as_uuid());
    }
    let event =
        Delivered::new(app.default_tenant(), "auth", "auth.user_updated".to_owned(), payload)
            .actor(Actor::user(actor))
            .subject(Some(format!("auth.user:{}", Uuid::now_v7())))
            .occurred_at(at)
            // Như outbox: id là UUIDv7 sinh lúc event xảy ra (gần bây giờ: `now_v7` giữ thứ tự ghi).
            .id(if Timestamp::now().since(at).as_secs() < 60 { Uuid::now_v7() } else { id_at(at) });
    recorder(app).handle(&event).await.unwrap();
    event.id
}

/// UUIDv7 sinh lúc `at`.
fn id_at(at: Timestamp) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis()).unwrap();
    uuid::Builder::from_unix_timestamp_millis(millis, &rand_bytes()).into_uuid()
}

fn rand_bytes() -> [u8; 10] {
    let random = Uuid::now_v7();
    let mut bytes = [0; 10];
    bytes.copy_from_slice(&random.as_bytes()[6..]);
    bytes
}

/// Gọi tool MCP `name` với token `who`: phần `structured_content` của kết quả (lỗi cũng nằm ở đó, có `code`).
async fn call_tool(app: &TestApp, who: &str, name: &str, arguments: Value) -> Value {
    let client = app.mcp(who).await.unwrap();
    let answer = client.call_tool(tool(name, arguments)).await.unwrap();
    client.cancel().await.unwrap();
    answer.structured_content.unwrap_or(Value::Null)
}

fn ids(page: &Value) -> Vec<Value> {
    page["data"].as_array().unwrap().iter().map(|entry| entry["id"].clone()).collect()
}

/// `from` / `to` lọc theo lúc xảy ra (gồm `from`, không gồm `to`), REST và tool MCP như nhau; `to` không sau
/// `from` báo lỗi cùng các lỗi khác.
#[tokio::test]
async fn loc_theo_khoang_thoi_gian() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("auditor", 9, &["audit.read"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let now = Timestamp::now();
        let (old, mid, new) = (
            now - Duration::from_hours(48),
            now - Duration::from_hours(24),
            now - Duration::from_hours(1),
        );
        let actor = Uuid::now_v7();
        let first = record(&app, actor, None, old, json!({"after": {"n": 1}})).await;
        let second = record(&app, actor, None, mid, json!({"after": {"n": 2}})).await;
        let third = record(&app, actor, None, new, json!({"after": {"n": 3}})).await;
        // `+` của độ lệch múi giờ thành dấu cách trong query string: mã hoá.
        let at = |time: Timestamp| time.to_rfc3339().replace('+', "%2B");
        let raw = |time: Timestamp| time.to_rfc3339();

        let uri = format!("/api/v1/audit?order=asc&from={}&to={}", at(mid), at(new));
        let (status, page) = get(&app, &uri, "auditor").await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(ids(&page), vec![json!(second)], "`from` gồm, `to` không gồm");
        let (_, since) = get(&app, &format!("/api/v1/audit?from={}", at(mid)), "auditor").await;
        assert_eq!(ids(&since), vec![json!(third), json!(second)]);
        let (_, until) = get(&app, &format!("/api/v1/audit?to={}", at(mid)), "auditor").await;
        assert_eq!(ids(&until), vec![json!(first)]);

        let uri = format!("/api/v1/audit?from={}&to={}&actor_kind=robot", at(new), at(mid));
        let (status, bad) = get(&app, &uri, "auditor").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let fields: Vec<&str> =
            bad["errors"].as_array().unwrap().iter().filter_map(|e| e["field"].as_str()).collect();
        assert_eq!(fields, ["actor_kind", "to"], "mọi lỗi một lần: {bad}");
        let (status, _) = get(&app, "/api/v1/audit?from=yesterday", "auditor").await;
        assert!(status.is_client_error());

        // Tool MCP: cùng bộ lọc, thêm `actor_kind` và tên người làm.
        let arguments =
            json!({"from": raw(old), "to": raw(mid), "actor_kind": "user", "include_actor": true});
        let page = call_tool(&app, "auditor", "audit.list_entries", arguments).await;
        assert_eq!(ids(&page), vec![json!(first)], "{page}");
        assert!(page["data"][0].get("actor_name").is_some(), "{page}");
        let arguments = json!({"actor_kind": "system"});
        let none = call_tool(&app, "auditor", "audit.list_entries", arguments).await;
        assert_eq!(none["data"], json!([]), "{none}");
        let arguments = json!({"from": raw(new), "to": raw(old)});
        let wrong = call_tool(&app, "auditor", "audit.list_entries", arguments).await;
        assert_eq!(wrong["code"], "validation_failed", "{wrong}");
        // Event ghi bù với `id` cố định cũ hơn lúc ghi tới nhiều giờ (bản xuất dữ liệu của kernel): audit lấy lúc xảy ra
        // là thời điểm trong `id` (lúc đổi bản ghi), nên bộ lọc theo khoảng `id` không bỏ sót nó.
        let changed = new - Duration::from_hours(20);
        let late = Delivered::new(
            app.default_tenant(),
            "kernel",
            "kernel.tenant_export_cancelled",
            json!({}),
        )
        .occurred_at(new)
        .id(id_at(changed));
        recorder(&app).handle(&late).await.unwrap();
        let window = format!(
            "/api/v1/audit?from={}&to={}",
            at(changed - Duration::from_mins(1)),
            at(changed + Duration::from_mins(1))
        );
        let (_, page) = get(&app, &window, "auditor").await;
        assert_eq!(ids(&page), vec![json!(late.id)], "{page}");
        let since = format!("/api/v1/audit?from={}", at(new - Duration::from_mins(1)));
        let (_, page) = get(&app, &since, "auditor").await;
        assert!(!ids(&page).contains(&json!(late.id)), "{page}");
    })
    .await
    .unwrap();
}

/// Cây gốc → A, B; A → A1. ID biết trước để khai người dùng giả.
struct Tree {
    a: OrgId,
    b: OrgId,
    a1: OrgId,
}

const OWN_USER: u128 = 4;

async fn branch_app(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let tree = Tree { a: org(), b: org(), a1: org() };
    let app = TestApp::builder(test)
        .member("north", 1, tree.a, &[("audit.read", Scope::Subtree)])
        .member("unit", 2, tree.a, &[("audit.read", Scope::Unit)])
        .member("own", OWN_USER, tree.a, &[("audit.read", Scope::Own)])
        .member("boss", 5, root_of(DEFAULT_TENANT), &[("audit.read", Scope::Tenant)])
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.b, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.a1, tree.a, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, tree)
}

/// `audit.read` cấp ở một nút chỉ cho thấy dòng về bản ghi ở nút đó (và nút con, theo độ sâu); độ sâu `own`: dòng
/// chính người đó làm. Danh sách, từng dòng, file xuất và tool MCP như nhau; nhánh anh em không lộ qua endpoint nào.
#[tokio::test]
async fn audit_read_theo_nhanh() {
    TestDatabase::run(async |test| {
        let (app, tree) = branch_app(test).await;
        let now = Timestamp::now();
        let someone = Uuid::now_v7();
        let marker = "MARKER-branch-b-91c";
        let in_a = record(&app, someone, Some(tree.a), now, json!({"after": {"n": "a"}})).await;
        let in_a1 = record(&app, someone, Some(tree.a1), now, json!({"after": {"n": "a1"}})).await;
        let in_b = record(&app, someone, Some(tree.b), now, json!({"after": {"n": marker}})).await;
        let at_root = record(&app, someone, None, now, json!({"after": {"n": "root"}})).await;
        let mine =
            record(&app, Uuid::from_u128(OWN_USER), Some(tree.b), now, json!({"after": {}})).await;

        let seen = async |who: &str| {
            let (status, page) = get(&app, "/api/v1/audit?order=asc", who).await;
            assert_eq!(status, StatusCode::OK, "{who}: {page}");
            ids(&page)
        };
        assert_eq!(seen("north").await, vec![json!(in_a), json!(in_a1)]);
        assert_eq!(seen("unit").await, vec![json!(in_a)]);
        assert_eq!(seen("own").await, vec![json!(mine)]);
        assert_eq!(
            seen("boss").await,
            vec![json!(in_a), json!(in_a1), json!(in_b), json!(at_root), json!(mine)]
        );

        let (status, problem) = get(&app, &format!("/api/v1/audit/{in_b}"), "north").await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("audit.entry_not_found"))
        );
        let (status, one) = get(&app, &format!("/api/v1/audit/{in_a1}"), "north").await;
        assert_eq!(status, StatusCode::OK, "{one}");
        assert_eq!(one["data"]["org_id"], json!(tree.a1.as_uuid()));

        let answer = app.get("/api/v1/audit/export").token("north").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let file = String::from_utf8(answer.body().to_vec()).unwrap();
        assert_eq!(file.lines().count(), 2, "{file}");
        assert!(!file.contains(marker));

        let page = call_tool(&app, "north", "audit.list_entries", json!({"order": "asc"})).await;
        assert_eq!(ids(&page), vec![json!(in_a), json!(in_a1)]);
        // Tool xuất lọc theo nhánh như REST: hai dòng của nhánh, không lộ dòng ngoài nhánh; `own` chỉ dòng của mình.
        let export = call_tool(&app, "north", "audit.export_entries", json!({})).await;
        assert_eq!(export["data"]["entries"], 2, "{export}");
        assert!(!export.to_string().contains(marker));
        let export = call_tool(&app, "own", "audit.export_entries", json!({})).await;
        assert_eq!(export["data"]["entries"], 1, "{export}");

        let seeded = [("id", in_b.to_string())];
        let violations = branch_leak_check(&app, "north", marker, &seeded).await.unwrap();
        assert_eq!(violations, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Xuất NDJSON (mặc định) và CSV: cũ nhất trước, cùng bộ lọc với danh sách, CSV chặn công thức bảng tính; người
/// thiếu `audit.read` bị từ chối. Tool MCP `audit.export_entries` trả đúng nội dung file REST, trần nhỏ hơn.
#[tokio::test]
async fn xuat_ndjson_va_csv() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("auditor", 9, &["audit.read"])
            .user("nobody", 8, &[])
            .module(Declared("auth", &["auth.user_updated"]))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let now = Timestamp::now();
        let actor = Uuid::now_v7();
        let first =
            record(&app, actor, None, now, json!({"after": {"name": "=HYPERLINK(\"x\");=1"}}))
                .await;
        let second = record(&app, actor, None, now, json!({"after": {"name": "Ấm, trà"}})).await;

        let answer = app.get("/api/v1/audit/export").token("auditor").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let content_type = answer.header("content-type");
        assert!(content_type.starts_with("application/x-ndjson"), "{content_type}");
        let disposition = answer.header("content-disposition");
        assert!(
            disposition.contains("attachment") && disposition.contains(".ndjson"),
            "{disposition}"
        );
        let lines: Vec<Value> = String::from_utf8(answer.body().to_vec())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            lines.iter().map(|line| line["id"].clone()).collect::<Vec<_>>(),
            [json!(first), json!(second)]
        );
        assert_eq!(lines[1]["after"]["name"], "Ấm, trà");

        let answer =
            app.get("/api/v1/audit/export?format=csv").token("auditor").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert!(answer.header("content-type").starts_with("text/csv"));
        let csv = String::from_utf8(answer.body().to_vec()).unwrap();
        let rows: Vec<&str> = csv.split("\r\n").filter(|row| !row.is_empty()).collect();
        assert_eq!(rows.len(), 3, "{csv}");
        assert!(rows[0].starts_with("id,occurred_at,recorded_at,module,action"), "{csv}");
        assert!(rows[1].starts_with(&first.to_string()), "{csv}");
        // JSON của `after` bắt đầu bằng `{`, không phải công thức; phần đứng sau `;` thì có thể bị cắt thành ô riêng: chặn.
        assert!(rows[1].contains(r#""{""name"":""=HYPERLINK(\""x\"");'=1""}""#), "{csv}");

        let uri = format!(
            "/api/v1/audit/export?to={}",
            (now - Duration::from_hours(1)).to_rfc3339().replace('+', "%2B")
        );
        let answer = app.get(&uri).token("auditor").send().await.unwrap();
        assert!(answer.body().is_empty(), "không dòng nào trước `to`");
        let (status, problem) = get(&app, "/api/v1/audit/export?format=xml", "auditor").await;
        assert!(status.is_client_error(), "{problem}");
        let (status, _) = get(&app, "/api/v1/audit/export", "nobody").await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Tool MCP: cùng nội dung với file REST, cùng quyền.
        let answer = call_tool(&app, "auditor", "audit.export_entries", json!({})).await;
        let data = &answer["data"];
        assert_eq!(data["entries"], 2, "{answer}");
        assert_eq!(data["media_type"], "application/x-ndjson");
        assert!(data["file_name"].as_str().unwrap().ends_with(".ndjson"));
        let file = String::from_utf8(
            app.get("/api/v1/audit/export").token("auditor").send().await.unwrap().body().to_vec(),
        )
        .unwrap();
        assert_eq!(data["content"], file.as_str());
        let answer =
            call_tool(&app, "auditor", "audit.export_entries", json!({"format": "csv"})).await;
        assert_eq!(answer["data"]["content"], csv.as_str(), "{answer}");
        // Người thiếu permission không thấy tool: gọi thì bị từ chối như tool không có.
        let client = app.mcp("nobody").await.unwrap();
        let denied = client.call_tool(tool("audit.export_entries", json!({}))).await.unwrap_err();
        assert!(format!("{denied:?}").contains("Unknown tool"), "{denied:?}");
        client.cancel().await.unwrap();

        // Trần của tool nhỏ hơn file REST: quá 1 MB trước / sau thì tool báo lỗi, REST vẫn trả file.
        let big = "x".repeat(1024 * 1024 + 1);
        record(&app, actor, None, now, json!({"after": {"name": big}})).await;
        let answer = call_tool(&app, "auditor", "audit.export_entries", json!({})).await;
        assert_eq!(answer["code"], "audit.export_too_large_for_tool", "{answer}");
        let (status, _) = get(&app, "/api/v1/audit/export", "auditor").await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Xếp một lần kiểm chuỗi (`POST`, 202 `pending`), chạy job, rồi đọc kết quả (`GET`).
pub(crate) async fn verified(app: &TestApp, who: &str) -> Value {
    let answer = app.post("/api/v1/audit/verification").token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.json());
    assert_eq!(answer.json()["data"]["pending"], true, "{}", answer.json());
    // Một lượt có thể chạy job theo lịch khác trước (neo, dọn): chạy tới khi hết job tới hạn.
    for _ in 0..10 {
        if app.run_jobs().await.unwrap() == 0 {
            break;
        }
    }
    let (status, body) = get(app, "/api/v1/audit/verification", who).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["pending"], false, "{body}");
    body
}

/// Kiểm chuỗi qua API (job): `unchecked` trước lần đầu; `intact` kèm số dòng; sửa một dòng trong database thì `broken`
/// chỉ ra dòng đầu tiên hỏng; cần `audit.verify` (có `audit.read` không đủ); tool MCP như REST; kết quả lưu bị sửa
/// ngoài chương trình thì không được tin.
#[tokio::test]
async fn kiem_chuoi_qua_api() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("checker", 9, &["audit.verify"])
            .user("auditor", 8, &["audit.read"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, never) = get(&app, "/api/v1/audit/verification", "checker").await;
        assert_eq!(status, StatusCode::OK, "{never}");
        assert_eq!(
            (never["data"]["status"].as_str(), never["data"]["pending"].as_bool()),
            (Some("unchecked"), Some(false))
        );
        let empty = verified(&app, "checker").await;
        assert_eq!(
            (empty["data"]["status"].as_str(), empty["data"]["entries"].as_u64()),
            (Some("intact"), Some(0)),
            "{empty}"
        );
        let now = Timestamp::now();
        let first = record(&app, Uuid::now_v7(), None, now, json!({"after": {"n": 1}})).await;
        record(&app, Uuid::now_v7(), None, now, json!({"after": {"n": 2}})).await;

        // Hai lần xếp liền nhau chỉ thành một job.
        let again = app.post("/api/v1/audit/verification").token("checker").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::ACCEPTED);
        let intact = verified(&app, "checker").await;
        assert_eq!(intact["data"]["status"], "intact", "{intact}");
        assert_eq!(intact["data"]["entries"], 2);
        assert!(intact["data"]["checked_at"].is_string());
        assert_eq!(
            intact["data"]["checkpoint_sequence"],
            Value::Null,
            "không cấu hình nơi lưu checkpoint"
        );
        let (_, idle) = get(&app, "/api/v1/audit/verification", "checker").await;
        assert_eq!(idle["data"]["pending"], false, "không còn lần kiểm nào chờ: {idle}");
        let (status, _) = get(&app, "/api/v1/audit/verification", "auditor").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let refused = app.post("/api/v1/audit/verification").token("auditor").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);

        crate::chain::tests::forge_actions(&app.default_tenant()).await;
        let broken = verified(&app, "checker").await;
        assert_eq!(broken["data"]["status"], "broken", "{broken}");
        assert_eq!(broken["data"]["broken_sequence"], 1);
        assert_eq!(broken["data"]["broken_entry_id"], json!(first));
        assert_eq!(broken["data"]["entries"], 0);
        assert!(broken["data"]["reason"].is_string());

        // Ai đó ghi thẳng database để kết quả lưu thành "nguyên vẹn": chữ ký không khớp, API vẫn báo `broken`.
        let tenant = app.default_tenant();
        let tx = tenant.db().begin_write().await.unwrap();
        tx.update::<crate::entity::Verification>()
            .set(crate::entity::Verification::STATUS, Some("intact".to_owned()))
            .set(crate::entity::Verification::BROKEN_SEQUENCE, None)
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (_, forged) = get(&app, "/api/v1/audit/verification", "checker").await;
        assert_eq!(forged["data"]["status"], "broken", "{forged}");

        // Job hỏng hẳn (dead-letter): không còn báo `pending` mãi, yêu cầu sau xếp được lần mới.
        let queued = app.post("/api/v1/audit/verification").token("checker").send().await.unwrap();
        assert_eq!(queued.json()["data"]["pending"], true);
        crate::verification::clear_pending(&app.default_tenant()).await.unwrap();
        let (_, idle) = get(&app, "/api/v1/audit/verification", "checker").await;
        assert_eq!(idle["data"]["pending"], false, "{idle}");
        while app.run_jobs().await.unwrap() > 0 {}

        // Tool MCP: bắt đầu một lần kiểm, rồi đọc kết quả.
        let started = call_tool(&app, "checker", "audit.verify_chain", json!({})).await;
        assert_eq!(started["data"]["pending"], true, "{started}");
        while app.run_jobs().await.unwrap() > 0 {}
        let answer = call_tool(&app, "checker", "audit.get_verification", json!({})).await;
        assert_eq!(answer["data"]["status"], "broken", "{answer}");
        assert_eq!(answer["data"]["broken_sequence"], 1, "{answer}");
    })
    .await
    .unwrap();
}

/// Khoá chuỗi bị sửa tay trong database (cho nghỉ mà không bọc lại): kết quả đã lưu và lần kiểm mới đều báo `broken` kèm
/// lý do, không thành lỗi "không mở được khoá".
#[tokio::test]
async fn khoa_chuoi_bi_sua_tay_thi_kiem_bao_hong() {
    use autoxide_kernel::unstable::db::SqlQueries as _;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("checker", 9, &["audit.verify"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let now = Timestamp::now();
        record(&app, Uuid::now_v7(), None, now, json!({"after": {"n": 1}})).await;
        let intact = verified(&app, "checker").await;
        assert_eq!(intact["data"]["status"], "intact", "{intact}");

        let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_data_keys SET retired_at = created_at WHERE retired_at IS NULL")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (status, stored) = get(&app, "/api/v1/audit/verification", "checker").await;
        assert_eq!(status, StatusCode::OK, "{stored}");
        assert_eq!(stored["data"]["status"], "broken", "{stored}");
        assert_eq!(stored["data"]["reason"], crate::chain::KEY_TAMPERED, "{stored}");

        let checked = verified(&app, "checker").await;
        assert_eq!(checked["data"]["status"], "broken", "{checked}");
        assert_eq!(checked["data"]["reason"], crate::chain::KEY_TAMPERED, "{checked}");
    })
    .await
    .unwrap();
}

/// Trường mang bí mật trong payload không vào audit log, và dòng đã che vẫn nằm trong chuỗi kiểm được.
#[tokio::test]
async fn che_bi_mat_khi_ghi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("auditor", 9, &["audit.read", "audit.verify"])
            .module(Declared("auth", &["auth.user_updated"]))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let payload = json!({
            "after": {"name": "smtp", "password": "hunter2", "secret_changed": true},
            "access_token": "tok-123"
        });
        record(&app, Uuid::now_v7(), None, Timestamp::now(), payload).await;
        let (_, page) = get(&app, "/api/v1/audit", "auditor").await;
        let entry = &page["data"][0];
        assert_eq!(entry["after"]["password"], crate::payload::REDACTED, "{page}");
        assert_eq!(entry["after"]["secret_changed"], true);
        assert_eq!(entry["details"]["access_token"], crate::payload::REDACTED);
        assert!(!page.to_string().contains("hunter2") && !page.to_string().contains("tok-123"));
        let checked = verified(&app, "auditor").await;
        assert_eq!(checked["data"]["status"], "intact", "{checked}");
    })
    .await
    .unwrap();
}

/// API key "chỉ bản ghi đã chọn" có `audit.read` / `audit.verify` vẫn không đọc, không xuất, không kiểm được audit log
/// (dòng audit chứa dữ liệu của mọi bản ghi, không chỉ bản ghi được chia sẻ cho key).
#[tokio::test]
async fn key_chi_ban_ghi_da_chon_khong_doc_audit() {
    TestDatabase::run(async |test| {
        let fenced = autoxide_kernel::access::Principal::new(
            Uuid::from_u128(7),
            ["audit.read".to_owned(), "audit.verify".to_owned()],
        )
        .via_api_key(Uuid::now_v7())
        .with_record_fence(["notes.read".to_owned()]);
        let app = TestApp::builder(test)
            .principal("fenced", fenced)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let marker = "MARKER-fenced-3be";
        let id =
            record(&app, Uuid::now_v7(), None, Timestamp::now(), json!({"after": {"n": marker}}))
                .await;
        // Tool MCP trước: API key có hạn mức số lời gọi mỗi giây, client MCP gọi vài lần.
        let page = call_tool(&app, "fenced", "audit.list_entries", json!({})).await;
        assert_eq!(page["data"], json!([]), "{page}");
        assert!(!page.to_string().contains(marker));
        let export = call_tool(&app, "fenced", "audit.export_entries", json!({})).await;
        assert_eq!(export["data"]["entries"], 0, "{export}");
        assert!(!export.to_string().contains(marker));
        let (status, page) = get(&app, "/api/v1/audit", "fenced").await;
        assert_eq!((status, page["data"].clone()), (StatusCode::OK, json!([])), "{page}");
        let (status, _) = get(&app, &format!("/api/v1/audit/{id}"), "fenced").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let answer = app.get("/api/v1/audit/export").token("fenced").send().await.unwrap();
        assert!(answer.body().is_empty());
        let (status, problem) = get(&app, "/api/v1/audit/verification", "fenced").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        let answer = app.post("/api/v1/audit/verification").token("fenced").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// `audit.verify` cấp ở một nút nhánh không đủ: kết quả nói về cả khách.
#[tokio::test]
async fn kiem_chuoi_can_quyen_o_nut_goc() {
    TestDatabase::run(async |test| {
        let (app, _) = branch_app_with(test, &[("audit.verify", Scope::Tenant)]).await;
        let (status, problem) = get(&app, "/api/v1/audit/verification", "branch").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        let answer = app.post("/api/v1/audit/verification").token("branch").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
        let answer = verified(&app, "root").await;
        assert_eq!(answer["data"]["status"], "intact", "{answer}");
    })
    .await
    .unwrap();
}

/// App có người `branch` giữ `grants` ở nút A và người `root` giữ chúng ở nút gốc.
async fn branch_app_with(test: &TestDatabase, grants: &[(&str, Scope)]) -> (TestApp, OrgId) {
    let a = OrgId::from_uuid(Uuid::now_v7());
    let app = TestApp::builder(test)
        .member("branch", 1, a, grants)
        .member("root", 2, root_of(DEFAULT_TENANT), grants)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, a)
}
