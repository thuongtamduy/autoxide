//! Phần còn lại của kernel dùng được qua API như quản trị viên thật (cả SQLite và Postgres): token chống
//! spam, xoá file, hoạt động của bản ghi, hộp việc, địa chỉ webhook của kết nối. Loại bản ghi là của module thử [`trial`](super::trial) — không module nào trong binary góp các điểm
//! mở rộng này.

use std::sync::Arc;

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::kit::{ANONYMOUS, call, call_tool, real_app_with};
use super::trial;

/// Gọi và đòi mã thành công (dưới 400); trả thân JSON.
async fn ok(app: &TestApp, method: &str, path: &str, who: &str, body: Option<Value>) -> Value {
    let (status, answer) = call(app, method, path, who, body).await;
    assert!(status.is_success(), "{method} {path}: {status} {answer}");
    answer
}

#[tokio::test]
async fn hoat_dong_ban_ghi_va_hop_viec() {
    TestDatabase::run(async |test| {
        let store = Arc::new(trial::Store::default());
        let module = trial::module(store.clone());
        let real = real_app_with(test, &[], |builder| builder.module(module)).await;
        let (app, admin) = (&real.app, real.admin.as_str());
        let tenant = app.default_tenant().id();

        // Token chống spam cho một biểu mẫu công khai: không cần đăng nhập.
        ok(app, "GET", "/api/v1/antispam/token?scope=trial:contact", ANONYMOUS, None).await;

        // File nhỏ tải lên bằng tool, xoá bằng REST.
        let body = json!({"name": "hello.txt", "content_type": "text/plain", "content_base64": "aGVsbG8="});
        let file = call_tool(app, admin, "files.upload_file", body).await;
        let file = file["id"].as_str().unwrap_or_else(|| panic!("{file}")).to_owned();
        ok(app, "DELETE", &format!("/api/v1/files/{file}"), admin, None).await;

        // Hoạt động của bản ghi: trang event (có thể rỗng) của một bản ghi đọc được.
        let item = store.add(tenant, "Hello");
        let activity = format!("/api/v1/kernel/records/{}/{item}/activity", trial::ITEM);
        let page = ok(app, "GET", &activity, admin, None).await;
        assert!(page["data"].is_array(), "{page}");

        // Hộp việc: một bản nháp chờ duyệt.
        let draft = store.add(tenant, "Draft");
        store.set_draft(tenant, draft, "Draft (new)");
        let work = ok(app, "GET", "/api/v1/kernel/work", admin, None).await;
        assert!(work.to_string().contains(&format!("{}:{draft}", trial::WORK)), "{work}");

        // Địa chỉ webhook của các kết nối đối tác (không kết nối nào: danh sách rỗng).
        call_tool(app, admin, "kernel.list_connection_webhooks", json!({})).await;
    })
    .await
    .unwrap();
}
