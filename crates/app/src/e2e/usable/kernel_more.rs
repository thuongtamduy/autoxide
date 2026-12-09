//! Phần còn lại của kernel dùng được qua API như quản trị viên thật (cả SQLite và Postgres): token chống
//! spam, xoá file, xoá ghi chú trên bản ghi, xuất danh sách rồi tải file, mở bản ghi theo mã, thao tác
//! hàng loạt, góc nhìn riêng, hộp việc (hoãn, giao việc), địa chỉ webhook của kết nối. Loại bản ghi là của
//! module thử [`trial`](super::trial) — không module nào trong binary góp các điểm mở rộng này.

use std::sync::Arc;

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::kit::{ANONYMOUS, call, call_tool, drain, id, real_app_with};
use super::trial;

/// Gọi và đòi mã thành công (dưới 400); trả thân JSON.
async fn ok(app: &TestApp, method: &str, path: &str, who: &str, body: Option<Value>) -> Value {
    let (status, answer) = call(app, method, path, who, body).await;
    assert!(status.is_success(), "{method} {path}: {status} {answer}");
    answer
}

#[tokio::test]
async fn xuat_tai_file_hang_loat_goc_nhin_va_hop_viec() {
    TestDatabase::run(async |test| {
        let store = Arc::new(trial::Store::default());
        let module = trial::module(store.clone());
        let real = real_app_with(test, &[], |builder| builder.module(module)).await;
        let (app, admin) = (&real.app, real.admin.as_str());
        let tenant = app.default_tenant().id();
        let me = ok(app, "GET", "/api/v1/auth/me", admin, None).await;
        let my_id = me["data"]["id"].as_str().unwrap_or_else(|| panic!("{me}")).to_owned();

        // Token chống spam cho một biểu mẫu công khai: không cần đăng nhập.
        ok(app, "GET", "/api/v1/antispam/token?scope=trial:contact", ANONYMOUS, None).await;

        // File nhỏ tải lên bằng tool, xoá bằng REST.
        let body = json!({"name": "hello.txt", "content_type": "text/plain", "content_base64": "aGVsbG8="});
        let file = call_tool(app, admin, "files.upload_file", body).await;
        let file = file["id"].as_str().unwrap_or_else(|| panic!("{file}")).to_owned();
        ok(app, "DELETE", &format!("/api/v1/files/{file}"), admin, None).await;

        // Ghi chú trên bản ghi: thêm rồi tác giả xoá.
        let item = store.add(tenant, "Hello");
        let notes = format!("/api/v1/kernel/records/{}/{item}/notes", trial::ITEM);
        let note = ok(app, "POST", &notes, admin, Some(json!({"body": "Typo in the title"}))).await;
        ok(app, "DELETE", &format!("{notes}/{}", id(&note)), admin, None).await;

        // Mở bản ghi theo mã.
        let found = ok(app, "GET", "/api/v1/kernel/resolve?code=Hello", admin, None).await;
        assert_eq!(found["data"]["id"], item.to_string(), "{found}");

        // Xuất danh sách thành CSV (job), rồi tải file.
        let export = json!({"resource": trial::LIST});
        let job = ok(app, "POST", "/api/v1/kernel/exports", admin, Some(export)).await;
        drain(app).await;
        let file = app
            .get(&format!("/api/v1/kernel/jobs/{}/file", id(&job)))
            .token(admin)
            .send()
            .await
            .unwrap();
        assert!(file.status_code().is_success(), "{}", file.text());
        assert!(file.text().contains("Hello"), "{}", file.text());

        // Thao tác hàng loạt trên danh sách (job), cần `Idempotency-Key`.
        let bulk = app
            .post(&format!("/api/v1/kernel/bulk/{}/archive", trial::LIST))
            .token(admin)
            .header("idempotency-key", "bulk-archive-1")
            .json(json!({"ids": [item.to_string()]}))
            .send()
            .await
            .unwrap();
        assert!(bulk.status_code().is_success(), "{}", bulk.text());
        drain(app).await;
        assert!(!store.get(tenant, item).unwrap().live, "bản ghi đã thôi dùng");

        // Góc nhìn riêng trên một danh sách: tạo, đổi tên, xoá.
        let view = json!({"name": "Recent", "resource": "audit.list_entries", "params": {}});
        let view = ok(app, "POST", "/api/v1/me/views", admin, Some(view)).await;
        let view = format!("/api/v1/me/views/{}", id(&view));
        ok(app, "PATCH", &view, admin, Some(json!({"name": "Latest"}))).await;
        ok(app, "DELETE", &view, admin, None).await;

        // Hộp việc: một bản nháp chờ duyệt; hoãn, bỏ hoãn, giao cho chính mình.
        let draft = store.add(tenant, "Draft");
        store.set_draft(tenant, draft, "Draft (new)");
        let work = ok(app, "GET", "/api/v1/kernel/work", admin, None).await;
        let key = format!("{}:{draft}", trial::WORK);
        assert!(work.to_string().contains(&draft.to_string()), "{work}");
        let snooze = format!("/api/v1/me/work/{key}/snooze");
        let until = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(24);
        ok(app, "POST", &snooze, admin, Some(json!({"until": until}))).await;
        ok(app, "DELETE", &snooze, admin, None).await;
        let assign = format!("/api/v1/me/work/{key}/assign");
        ok(app, "POST", &assign, admin, Some(json!({"user_id": my_id}))).await;

        // Địa chỉ webhook của các kết nối đối tác (không kết nối nào: danh sách rỗng).
        call_tool(app, admin, "kernel.list_connection_webhooks", json!({})).await;
    })
    .await
    .unwrap();
}
