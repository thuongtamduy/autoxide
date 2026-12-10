//! Gói và hạn mức thật (bên cung cấp mặc định của kernel, gói là dữ liệu): nhân sự nền tảng tạo gói, gán cho
//! khách; hạn mức chặn thật ở module (`files` dung lượng), ở tầng HTTP (`kernel.api_requests` → 429); khách tự
//! xem gói của mình nhưng không đụng được API nền tảng; khách nền tảng không bao giờ bị giới hạn. Mọi module thật,
//! chạy trên cả SQLite và Postgres.

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::usable::kit::{call, call_tool, expect};

const PLATFORM: &str = "admin";
const OWNER: &str = "owner";

/// Permission của chủ khách `acme`: tải file, xem gói của mình (và thử — không được — quản lý gói).
const OWNER_PERMISSIONS: &[&str] =
    &["files.upload", "kernel.usage.read", "kernel.plans.read", "kernel.plans.manage"];

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-plans-{}", uuid::Uuid::now_v7()));
    let permissions = super::usable::kit::every_permission();
    let permissions: Vec<&str> = permissions.iter().map(String::as_str).collect();
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .tenant("acme")
        .user(PLATFORM, 0xad, &permissions)
        .user_in("acme", OWNER, 0xac, OWNER_PERMISSIONS);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

async fn upload(app: &TestApp, who: &str, bytes: &'static str) -> (u16, Value) {
    let (status, answer) =
        super::file_upload::upload(app, who, "note.txt", "text/plain", bytes.as_bytes()).await;
    (status, answer)
}

fn limit<'a>(status: &'a Value, key: &str) -> &'a Value {
    status["data"]["limits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|limit| limit["key"] == key)
        .unwrap_or_else(|| panic!("no limit {key} in {status}"))
}

#[tokio::test]
async fn goi_that_chan_dung_luong_va_luot_request() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        // Chưa có gói nào: khách không giới hạn, không ghi sổ.
        let mine = expect(&app, "GET", "/api/v1/kernel/plan", OWNER, None, 200).await;
        assert_eq!(mine["data"]["source"], "none", "{mine}");
        assert_eq!(limit(&mine, "files.storage_bytes")["used"], Value::Null);
        let (status, _) = upload(&app, OWNER, "before any plan").await;
        assert_eq!(status, 200);

        // Khách không đụng được API nền tảng dù role có permission.
        for (method, path, body) in [
            ("GET", "/api/v1/kernel/plans", None),
            ("POST", "/api/v1/kernel/plans", Some(json!({"code": "free", "name": "Free"}))),
            ("PUT", "/api/v1/kernel/tenants/acme/plan", Some(json!({"plan": "free"}))),
            ("GET", "/api/v1/kernel/tenants/acme/plan", None),
        ] {
            let (status, refused) = call(&app, method, path, OWNER, body).await;
            assert_eq!(status.as_u16(), 403, "{method} {path}: {refused}");
            assert_eq!(refused["code"], "tenant_platform_only", "{refused}");
        }

        // Nhân sự nền tảng tạo gói; khoá lạ và mức âm bị từ chối một lần.
        let bad = json!({"code": "Bad Code", "name": "x", "limits": {"nope.limit": 1, "files.storage_bytes": -1}});
        let refused = expect(&app, "POST", "/api/v1/kernel/plans", PLATFORM, Some(bad), 422).await;
        assert_eq!(refused["errors"].as_array().unwrap().len(), 3, "{refused}");
        let body = json!({
            "code": "small",
            "name": "Small",
            "limits": {"files.storage_bytes": 40, "kernel.api_requests": 1_000_000},
        });
        let created = expect(&app, "POST", "/api/v1/kernel/plans", PLATFORM, Some(body), 201).await;
        assert_eq!(created["data"]["modules"], json!(["*"]));
        let again = json!({"code": "small", "name": "Again"});
        let taken = expect(&app, "POST", "/api/v1/kernel/plans", PLATFORM, Some(again), 409).await;
        assert_eq!(taken["code"], "plan_code_taken");
        let list = expect(&app, "GET", "/api/v1/kernel/plans", PLATFORM, None, 200).await;
        assert_eq!(list["data"].as_array().unwrap().len(), 1, "{list}");

        // Gán gói: đối soát ngay, phần đã dùng (15 byte) được tính.
        let assign = json!({"plan": "small"});
        let status =
            expect(&app, "PUT", "/api/v1/kernel/tenants/acme/plan", PLATFORM, Some(assign), 200)
                .await;
        assert_eq!(status["data"]["source"], "assigned", "{status}");
        assert_eq!(limit(&status, "files.storage_bytes")["used"], 15, "{status}");
        assert_eq!(limit(&status, "files.storage_bytes")["max"], 40);

        // Hạn mức dung lượng chặn thật: 15 + 20 vừa, thêm 20 nữa thì vượt 40.
        let (status, _) = upload(&app, OWNER, "twenty bytes exactly").await;
        assert_eq!(status, 200);
        let (status, refused) = upload(&app, OWNER, "twenty more bytes!!!").await;
        assert_eq!(status, 403, "{refused}");
        assert_eq!(refused["code"], "limit_exceeded", "{refused}");
        let mine = expect(&app, "GET", "/api/v1/kernel/plan", OWNER, None, 200).await;
        assert_eq!(limit(&mine, "files.storage_bytes")["used"], 35, "{mine}");
        // Lượt tải lên đang dở chiếm chỗ như một file; đối soát (gán lại gói) không đếm nó hai lần — không thì mọi lượt
        // sau bị từ chối oan. Huỷ thì trả chỗ.
        let start = json!({"name": "half.bin", "content_type": "application/octet-stream", "size": 5});
        let pending = expect(&app, "POST", "/api/v1/files/uploads", OWNER, Some(start), 201).await;
        let again = json!({"plan": "small"});
        let status =
            expect(&app, "PUT", "/api/v1/kernel/tenants/acme/plan", PLATFORM, Some(again), 200).await;
        assert_eq!(limit(&status, "files.storage_bytes")["used"], 40, "{status}");
        let cancel = format!("/api/v1/files/uploads/{}", pending["data"]["id"].as_str().unwrap());
        expect(&app, "DELETE", &cancel, OWNER, None, 204).await;
        let mine = expect(&app, "GET", "/api/v1/kernel/plan", OWNER, None, 200).await;
        assert_eq!(limit(&mine, "files.storage_bytes")["used"], 35, "{mine}");

        // Khách nền tảng không bao giờ bị giới hạn, cũng không gán gói được.
        let refused = expect(
            &app,
            "PUT",
            "/api/v1/kernel/tenants/default/plan",
            PLATFORM,
            Some(json!({"plan": "small"})),
            409,
        )
        .await;
        assert_eq!(refused["code"], "plan_platform_tenant");

        // Sửa gói (If-Match): hạ lượt request xuống 3 rồi dùng quá → 429 sau lần gộp số đếm.
        let read = app.get("/api/v1/kernel/plans/small").token(PLATFORM).send().await.unwrap();
        let etag = read.header("etag").to_owned();
        let changes = json!({"limits": {"files.storage_bytes": 40, "kernel.api_requests": 3}});
        let patched = app
            .request(autoxide_testkit::http::Method::PATCH, "/api/v1/kernel/plans/small")
            .token(PLATFORM)
            .header("if-match", &etag)
            .json(changes)
            .send()
            .await
            .unwrap();
        assert_eq!(patched.status_code().as_u16(), 200, "{}", patched.text());
        let stale = app
            .request(autoxide_testkit::http::Method::PATCH, "/api/v1/kernel/plans/small")
            .token(PLATFORM)
            .header("if-match", &etag)
            .json(json!({"name": "Late"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code().as_u16(), 412, "{}", stale.text());
        // Hết lượt request: mọi module bị chặn, kể cả module nền (`files`); chỉ module của kernel còn trả lời (xem gói).
        for _ in 0..4 {
            expect(&app, "GET", "/api/v1/files", OWNER, None, 200).await;
        }
        app.modules().entitlements().flush_usage("test", 1).await;
        let (status, refused) = call(&app, "GET", "/api/v1/files", OWNER, None).await;
        assert_eq!(status.as_u16(), 429, "module nền cũng bị chặn: {refused}");
        assert_eq!(refused["code"], "quota_exhausted", "{refused}");
        let tool = app.mcp(OWNER).await.unwrap();
        let answer = tool.call_tool(autoxide_testkit::tool("files.list_files", json!({}))).await;
        assert!(format!("{answer:?}").contains("quota_exhausted"), "{answer:?}");
        expect(&app, "GET", "/api/v1/kernel/plan", OWNER, None, 200).await;
        // Khách nền tảng vẫn gọi được.
        expect(&app, "GET", "/api/v1/kernel/tenants/acme/plan", PLATFORM, None, 200).await;
        // Nâng mức: lần gộp số đếm kế tiếp thử lại khách đang bị chặn và mở cho khách, không chờ tới tháng sau.
        let unlimited = json!({"limits": {"files.storage_bytes": 40, "kernel.api_requests": null}});
        expect(&app, "PATCH", "/api/v1/kernel/plans/small", PLATFORM, Some(unlimited), 200).await;
        app.modules().entitlements().flush_usage("test", 2).await;
        expect(&app, "GET", "/api/v1/files", OWNER, None, 200).await;

        // Gói đang có khách dùng thì không xoá được; bỏ gói của khách rồi xoá.
        let refused =
            expect(&app, "DELETE", "/api/v1/kernel/plans/small", PLATFORM, None, 409).await;
        assert_eq!(refused["code"], "plan_in_use");
        expect(&app, "DELETE", "/api/v1/kernel/tenants/acme/plan", PLATFORM, None, 204).await;
        let status = expect(&app, "GET", "/api/v1/kernel/tenants/acme/plan", PLATFORM, None, 200)
            .await;
        assert_eq!(status["data"]["source"], "none", "{status}");
        expect(&app, "DELETE", "/api/v1/kernel/plans/small", PLATFORM, None, 204).await;
        expect(&app, "GET", "/api/v1/kernel/plans/small", PLATFORM, None, 404).await;
    })
    .await
    .unwrap();
}

/// Gói mặc định áp cho khách chưa gán gói; tool MCP gọi cùng service như REST.
#[tokio::test]
async fn goi_mac_dinh_va_tool_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let plan = call_tool(
            &app,
            PLATFORM,
            "kernel.create_plan",
            json!({"code": "basic", "name": "Basic", "is_default": true, "limits": {"files.storage_bytes": 10}}),
        )
        .await;
        assert_eq!(plan["is_default"], true, "{plan}");
        let listed = call_tool(&app, PLATFORM, "kernel.list_plans", json!({})).await;
        assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
        let read = call_tool(&app, PLATFORM, "kernel.get_plan", json!({"plan": "basic"})).await;
        assert_eq!(read["code"], "basic");

        // Khách chưa gán gói nhận gói mặc định: 11 byte vượt mức 10.
        let mine = call_tool(&app, OWNER, "kernel.my_plan", json!({})).await;
        assert_eq!(mine["source"], "default", "{mine}");
        let (status, refused) = upload(&app, OWNER, "eleven byte").await;
        assert_eq!(status, 403, "{refused}");

        // Gán gói kèm mức riêng của khách (ghi đè), rồi bỏ.
        let set = call_tool(
            &app,
            PLATFORM,
            "kernel.set_tenant_plan",
            json!({"tenant": "acme", "plan": "basic", "limits": {"files.storage_bytes": null}}),
        )
        .await;
        assert_eq!(set["source"], "assigned", "{set}");
        assert_eq!(set["overrides"]["files.storage_bytes"], Value::Null);
        let (status, _) = upload(&app, OWNER, "eleven byte").await;
        assert_eq!(status, 200, "mức riêng `null`: không giới hạn");
        let got = call_tool(&app, PLATFORM, "kernel.get_tenant_plan", json!({"tenant": "acme"})).await;
        assert_eq!(got["plan"]["code"], "basic");
        let removed =
            call_tool(&app, PLATFORM, "kernel.remove_tenant_plan", json!({"tenant": "acme"})).await;
        assert_eq!(removed["source"], "default", "{removed}");

        let updated = call_tool(
            &app,
            PLATFORM,
            "kernel.update_plan",
            json!({"plan": "basic", "is_default": false}),
        )
        .await;
        assert_eq!(updated["is_default"], false);
        let mine = call_tool(&app, OWNER, "kernel.my_plan", json!({})).await;
        assert_eq!(mine["source"], "none", "{mine}");
        call_tool(&app, PLATFORM, "kernel.delete_plan", json!({"plan": "basic"})).await;
        let listed = call_tool(&app, PLATFORM, "kernel.list_plans", json!({})).await;
        assert_eq!(listed.as_array().unwrap().len(), 0, "{listed}");
    })
    .await
    .unwrap();
}
