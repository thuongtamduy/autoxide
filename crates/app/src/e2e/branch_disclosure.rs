//! Người làm ở một nhánh không thấy dữ liệu nhánh khác qua đường phụ (cả SQLite và Postgres):
//!
//! - "Hoạt động gần đây" (`GET /api/v1/audit/activity`, field GraphQL `audit_list_activity`) chỉ có mục về bản ghi
//!   người gọi đọc được — cùng phạm vi với REST đọc chính bản ghi đó; trang và cursor vẫn đúng.
//! - Tạo khách hàng với số đã có hồ sơ ở nhánh khác: vẫn 409 nhưng không nêu id hồ sơ người gọi không đọc được.

use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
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

/// Cây: gốc → bắc, gốc → nam. `admin` có mọi quyền; `north` đọc biểu mẫu, bài viết, khách hàng và tạo khách hàng
/// chỉ ở nhánh bắc (`subtree`).
async fn setup(test: &TestDatabase) -> Setup {
    let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
    let grants: Vec<(&str, Scope)> = [
        "forms.read",
        "forms.manage",
        "content.read",
        "content.write",
        "customers.read",
        "customers.manage",
    ]
    .into_iter()
    .map(|permission| (permission, Scope::Subtree))
    .collect();
    let mut builder = TestApp::builder(test)
        .principal("admin", Principal::with_all_permissions(Uuid::from_u128(1)))
        .member("north", 2, north, &grants);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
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
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

async fn form(app: &TestApp, who: &str, org: OrgId, name: &str) -> String {
    let body = json!({"org_id": org.as_uuid(), "key": format!("k{}", Uuid::now_v7().simple()), "name": name,
        "fields": [{"key": "e", "type": "email", "label": {"en": "E"}}]});
    let (status, created) = call(app, who, "POST", "/api/v1/forms", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Mọi câu hoạt động `who` thấy, theo từng trang `limit` (đi hết `next_cursor`).
async fn activity(app: &TestApp, who: &str, limit: u32) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut uri = format!("/api/v1/audit/activity?limit={limit}");
    loop {
        let (status, page) = call(app, who, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let data = page["data"].as_array().unwrap();
        assert!(data.len() <= limit as usize, "{page}");
        sentences.extend(data.iter().map(|line| line["sentence"].as_str().unwrap().to_owned()));
        match page["pagination"]["next_cursor"].as_str() {
            Some(cursor) => {
                // Trang giữa luôn đầy: lọc nằm trong câu truy vấn, không cắt sau khi lấy trang.
                assert_eq!(data.len(), limit as usize, "{page}");
                uri = format!("/api/v1/audit/activity?limit={limit}&cursor={cursor}");
            }
            None => break,
        }
    }
    sentences
}

#[tokio::test]
async fn hoat_dong_chi_co_muc_nguoi_goi_doc_duoc() {
    TestDatabase::run(async |test| {
        let Setup { app, north, south } = setup(test).await;
        let south_form = form(&app, "admin", south, "South HR complaints").await;
        let mut north_forms = Vec::new();
        for index in 0..3 {
            north_forms.push(form(&app, "north", north, &format!("North form {index}")).await);
        }
        let (status, draft) = call(&app, "admin", "POST", "/api/v1/content/entries",
            Some(json!({"kind": "post", "title": "Confidential admin draft"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{draft}");
        let draft = draft["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;

        // REST đọc chính các bản ghi: ngoài phạm vi → 404.
        let (status, _) = call(&app, "north", "GET", &format!("/api/v1/forms/{south_form}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(&app, "north", "GET", &format!("/api/v1/content/entries/{draft}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Người có mọi quyền thấy cả.
        let all = activity(&app, "admin", 100).await.join("\n");
        assert!(all.contains("South HR complaints") && all.contains("Confidential admin draft"), "{all}");

        // Người ở nhánh bắc: chỉ biểu mẫu của nhánh bắc, đi từng trang 2 dòng.
        for limit in [2, 100] {
            let seen = activity(&app, "north", limit).await;
            let text = seen.join("\n");
            assert!(!text.contains("South HR complaints"), "{text}");
            assert!(!text.contains("Confidential admin draft"), "{text}");
            for index in 0..3 {
                assert!(text.contains(&format!("North form {index}")), "{text}");
            }
        }

        // GraphQL chạy cùng handler: cùng kết quả.
        let answer = app
            .post("/api/v1/graphql")
            .token("north")
            .without_idempotency_key()
            .json(json!({"query": "{ audit_list_activity(first: 50) { nodes { subject sentence } } }"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let text = answer.text();
        assert!(text.contains("North form 0"), "{text}");
        assert!(!text.contains("South HR complaints") && !text.contains(&south_form), "{text}");
        assert!(!text.contains("Confidential admin draft") && !text.contains(&draft), "{text}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_trung_o_nhanh_khac_khong_lo_ho_so() {
    TestDatabase::run(async |test| {
        let Setup { app, north, south } = setup(test).await;
        let phone = "0912 345 678";
        let (status, south_profile) = call(&app, "admin", "POST", "/api/v1/customers",
            Some(json!({"phone": phone, "full_name": "Secret South Customer", "org_id": south.as_uuid()}))).await;
        assert_eq!(status, StatusCode::CREATED, "{south_profile}");
        let south_id = south_profile["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = call(&app, "north", "GET", &format!("/api/v1/customers/{south_id}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Người ở nhánh bắc dùng cùng số: 409 không kèm id (hay gì khác) của hồ sơ nhánh nam.
        let (status, taken) = call(&app, "north", "POST", "/api/v1/customers",
            Some(json!({"phone": phone, "full_name": "probe", "org_id": north.as_uuid()}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{taken}");
        assert_eq!(taken["code"], "customers.phone_taken_elsewhere", "{taken}");
        let text = taken.to_string();
        assert!(!text.contains(&south_id) && !text.contains("Secret South"), "{text}");

        // Người đọc được hồ sơ đó vẫn nhận id để mở.
        let (status, taken) = call(&app, "admin", "POST", "/api/v1/customers",
            Some(json!({"phone": phone, "full_name": "again"}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{taken}");
        assert_eq!(taken["code"], "customers.phone_taken", "{taken}");
        assert!(taken.to_string().contains(&south_id), "{taken}");
    })
    .await
    .unwrap();
}
