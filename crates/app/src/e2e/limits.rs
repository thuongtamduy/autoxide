//! Hạn mức theo khách, sổ thật của kernel (mức là dữ liệu): nhân sự nền tảng đặt mức mặc định và mức riêng của
//! khách; hạn mức chặn thật ở module (`files` dung lượng), ở tầng HTTP (`kernel.api_requests` → 429); khách tự
//! xem lượng dùng của mình nhưng không đụng được API nền tảng; khách nền tảng không bao giờ bị giới hạn. Mọi module
//! thật, chạy trên cả SQLite và Postgres.

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::usable::kit::{call, call_tool, expect};

const PLATFORM: &str = "admin";
const OWNER: &str = "owner";

const DEFAULTS: &str = "/api/v1/kernel/limits";
const ACME: &str = "/api/v1/kernel/tenants/acme/limits";
const MINE: &str = "/api/v1/kernel/usage";

/// Permission của chủ khách `acme`: tải file, xem lượng dùng của mình (và thử — không được — quản lý hạn mức).
const OWNER_PERMISSIONS: &[&str] =
    &["files.upload", "kernel.usage.read", "kernel.limits.read", "kernel.limits.manage"];

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-limits-{}", uuid::Uuid::now_v7()));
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
async fn han_muc_chan_dung_luong_va_luot_request() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        // Chưa có mức nào: khách không giới hạn, không ghi sổ.
        let mine = expect(&app, "GET", MINE, OWNER, None, 200).await;
        assert_eq!(limit(&mine, "files.storage_bytes")["max"], Value::Null, "{mine}");
        assert_eq!(limit(&mine, "files.storage_bytes")["used"], Value::Null, "{mine}");
        let (status, _) = upload(&app, OWNER, "before any plan").await;
        assert_eq!(status, 200);

        // Khách không đụng được API nền tảng dù role có permission.
        for (method, path, body) in [
            ("GET", DEFAULTS, None),
            ("PUT", DEFAULTS, Some(json!({"limits": {}}))),
            ("GET", ACME, None),
            ("PUT", ACME, Some(json!({"limits": {"files.storage_bytes": null}}))),
        ] {
            let (status, refused) = call(&app, method, path, OWNER, body).await;
            assert_eq!(status.as_u16(), 403, "{method} {path}: {refused}");
            assert_eq!(refused["code"], "tenant_platform_only", "{refused}");
        }

        // Khoá lạ và mức âm bị từ chối một lần.
        let bad = json!({"limits": {"nope.limit": 1, "files.storage_bytes": -1}});
        let refused = expect(&app, "PUT", ACME, PLATFORM, Some(bad), 422).await;
        assert_eq!(refused["errors"].as_array().unwrap().len(), 2, "{refused}");

        // Đặt mức: đối soát ngay, phần đã dùng (15 byte) được tính.
        let levels =
            json!({"limits": {"files.storage_bytes": 40, "kernel.api_requests": 1_000_000}});
        let status = expect(&app, "PUT", ACME, PLATFORM, Some(levels.clone()), 200).await;
        assert_eq!(limit(&status, "files.storage_bytes")["used"], 15, "{status}");
        assert_eq!(limit(&status, "files.storage_bytes")["max"], 40);

        // Hạn mức dung lượng chặn thật: 15 + 20 vừa, thêm 20 nữa thì vượt 40.
        let (status, _) = upload(&app, OWNER, "twenty bytes exactly").await;
        assert_eq!(status, 200);
        let (status, refused) = upload(&app, OWNER, "twenty more bytes!!!").await;
        assert_eq!(status, 403, "{refused}");
        assert_eq!(refused["code"], "limit_exceeded", "{refused}");
        let mine = expect(&app, "GET", MINE, OWNER, None, 200).await;
        assert_eq!(limit(&mine, "files.storage_bytes")["used"], 35, "{mine}");
        // Lượt tải lên đang dở chiếm chỗ như một file; đối soát (đặt lại hạn mức) không đếm nó hai lần — không thì mọi
        // lượt sau bị từ chối oan. Huỷ thì trả chỗ.
        let start =
            json!({"name": "half.bin", "content_type": "application/octet-stream", "size": 5});
        let pending = expect(&app, "POST", "/api/v1/files/uploads", OWNER, Some(start), 201).await;
        let status = expect(&app, "PUT", ACME, PLATFORM, Some(levels), 200).await;
        assert_eq!(limit(&status, "files.storage_bytes")["used"], 40, "{status}");
        let cancel = format!("/api/v1/files/uploads/{}", pending["data"]["id"].as_str().unwrap());
        expect(&app, "DELETE", &cancel, OWNER, None, 204).await;
        let mine = expect(&app, "GET", MINE, OWNER, None, 200).await;
        assert_eq!(limit(&mine, "files.storage_bytes")["used"], 35, "{mine}");

        // Khách nền tảng không bao giờ bị giới hạn, cũng không đặt hạn mức được.
        let refused = expect(
            &app,
            "PUT",
            "/api/v1/kernel/tenants/default/limits",
            PLATFORM,
            Some(json!({"limits": {"files.storage_bytes": 40}})),
            409,
        )
        .await;
        assert_eq!(refused["code"], "limits_platform_tenant");

        // Hạ lượt request xuống 3 rồi dùng quá → 429 sau lần gộp số đếm.
        let few = json!({"limits": {"files.storage_bytes": 40, "kernel.api_requests": 3}});
        expect(&app, "PUT", ACME, PLATFORM, Some(few), 200).await;
        // Hết lượt request: mọi module bị chặn; chỉ module của kernel còn trả lời (xem lượng dùng).
        for _ in 0..4 {
            expect(&app, "GET", "/api/v1/files", OWNER, None, 200).await;
        }
        app.modules().entitlements().flush_usage("test", 1).await;
        let (status, refused) = call(&app, "GET", "/api/v1/files", OWNER, None).await;
        assert_eq!(status.as_u16(), 429, "{refused}");
        assert_eq!(refused["code"], "quota_exhausted", "{refused}");
        let tool = app.mcp(OWNER).await.unwrap();
        let answer = tool.call_tool(autoxide_testkit::tool("files.list_files", json!({}))).await;
        assert!(format!("{answer:?}").contains("quota_exhausted"), "{answer:?}");
        expect(&app, "GET", MINE, OWNER, None, 200).await;
        // Khách nền tảng vẫn gọi được.
        expect(&app, "GET", ACME, PLATFORM, None, 200).await;
        // Nâng mức: lần gộp số đếm kế tiếp thử lại khách đang bị chặn và mở cho khách, không chờ tới tháng sau.
        let unlimited = json!({"limits": {"files.storage_bytes": 40, "kernel.api_requests": null}});
        expect(&app, "PUT", ACME, PLATFORM, Some(unlimited), 200).await;
        app.modules().entitlements().flush_usage("test", 2).await;
        expect(&app, "GET", "/api/v1/files", OWNER, None, 200).await;

        // Gỡ mọi mức của khách: không còn giới hạn, tải tiếp được.
        let status = expect(&app, "PUT", ACME, PLATFORM, Some(json!({"limits": {}})), 200).await;
        assert_eq!(status["data"]["own"], json!({}), "{status}");
        assert_eq!(limit(&status, "files.storage_bytes")["max"], Value::Null, "{status}");
        let (status, _) = upload(&app, OWNER, "twenty more bytes!!!").await;
        assert_eq!(status, 200);
    })
    .await
    .unwrap();
}

/// Mức mặc định áp cho khách chưa có mức riêng; tool MCP gọi cùng service như REST.
#[tokio::test]
async fn muc_mac_dinh_va_tool_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ten = json!({"limits": {"files.storage_bytes": 10}});
        let set = call_tool(&app, PLATFORM, "kernel.set_default_limits", ten.clone()).await;
        assert_eq!(set["limits"], ten["limits"], "{set}");
        let read = call_tool(&app, PLATFORM, "kernel.get_default_limits", json!({})).await;
        assert_eq!(read, set);

        // Khách chưa có mức riêng theo mức mặc định: 11 byte vượt mức 10.
        let storage =
            |answer: &Value| limit(&json!({"data": answer}), "files.storage_bytes").clone();
        let mine = call_tool(&app, OWNER, "kernel.get_my_usage", json!({})).await;
        assert_eq!(storage(&mine)["max"], 10, "{mine}");
        let (status, refused) = upload(&app, OWNER, "eleven byte").await;
        assert_eq!(status, 403, "{refused}");

        // Mức riêng của khách thay mức mặc định, rồi bỏ.
        let own = json!({"tenant": "acme", "limits": {"files.storage_bytes": null}});
        let set = call_tool(&app, PLATFORM, "kernel.set_tenant_limits", own).await;
        assert_eq!(set["own"], json!({"files.storage_bytes": null}), "{set}");
        let (status, _) = upload(&app, OWNER, "eleven byte").await;
        assert_eq!(status, 200, "mức riêng `null`: không giới hạn");
        let got =
            call_tool(&app, PLATFORM, "kernel.get_tenant_limits", json!({"tenant": "acme"})).await;
        assert_eq!(got["own"], set["own"]);
        let none = json!({"tenant": "acme", "limits": {}});
        let removed = call_tool(&app, PLATFORM, "kernel.set_tenant_limits", none).await;
        assert_eq!(storage(&removed)["max"], 10, "{removed}");
        assert_eq!(storage(&removed)["used"], 11, "{removed}");
    })
    .await
    .unwrap();
}
