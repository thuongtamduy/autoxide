//! Operation chỉ khai `bearer` (không khai `apiKey`) trong OpenAPI thật sự từ chối API key: một API key mang MỌI
//! permission gọi từng operation như vậy phải nhận 401/403 với mã từ chối key (`…session_required`,
//! `auth.api_key_cannot_…`, `step_up_not_delegable`). Kernel bỏ `apiKey` khỏi tài liệu khi operation khai
//! `x-session-only` hay nêu mã từ chối key (`crates/kernel/src/http/openapi.rs`, `API_KEY_REFUSED`). Tài liệu nói "key không gọi được" mà service vẫn nhận
//! key thì agent cầm key làm được việc chỉ người đã nhập mật khẩu được làm (đổi mật khẩu, duyệt KYC, tạo key mới…).
//!
//! Request dùng dữ liệu mẫu theo schema (cùng bộ dò với `e2e::x_permissions::kiem_quyen_truoc_du_lieu_va_ban_ghi`)
//! và ID ngẫu nhiên: service phải từ chối key TRƯỚC khi tìm bản ghi, nên 404 là phát hiện (câu trả lời cho key không được phụ thuộc bản ghi nào tồn tại). Bài
//! `e2e::agents::thao_tac_ghi_api_key_thi_nhan_api_key` kiểm chiều ngược (operation khai `apiKey` nhận key).

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::access::{probe, send};

const PASSWORD: &str = "correct horse battery staple";

/// Mã lỗi nói "API key không được làm việc này".
fn refuses_key(code: &str) -> bool {
    // `kernel.approval_forbidden` không tính: key nhận `kernel.approval_session_required` trước khi tìm yêu cầu,
    // còn `approval_forbidden` chỉ dành cho người đăng nhập thiếu permission.
    // `step_up_not_delegable`: việc đòi người vừa xác nhận lại (xuất dữ liệu của khách), key không xác nhận lại được.
    code.ends_with("session_required")
        || code.starts_with("auth.api_key_cannot_")
        || code == "step_up_not_delegable"
}

#[tokio::test]
async fn thao_tac_chi_bearer_tu_choi_api_key() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-bearer-{}", uuid::Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            // Bật OAuth để các operation duyệt client MCP tới bước kiểm key (tắt thì chúng trả 404 trước).
            .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
            // URL `https`: production, khoá gốc bắt buộc.
            .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
            .setting(
                "AUTOXIDE_AUTH_OAUTH_CONSENT_URL",
                "https://app.example.com/connect?request={token}",
            )
            // Một key gọi vài chục operation liền: không để giới hạn tốc độ theo key trả 429 thay câu trả lời thật.
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST", "1000");
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let document = serde_json::to_value(app.openapi()).unwrap();

        let account = NewAccount::new("root@example.com".to_owned(), "Root".to_owned())
            .password(Some(PASSWORD.to_owned()))
            .admin(true);
        app.api::<dyn Accounts>()
            .unwrap()
            .create(&TenantContext::default_on(app.database().clone()), account)
            .await
            .unwrap();
        let slug = app.default_tenant().slug().to_owned();
        let session =
            super::usable::kit::admin_login_in(&app, &slug, "root@example.com", PASSWORD).await;
        // Key mang mọi permission mà một operation chỉ-bearer nêu (một key giữ tối đa 200, không đủ chỗ cho mọi
        // permission): permission không phải lý do bị từ chối.
        let mut permissions = std::collections::BTreeSet::new();
        let mut operations = Vec::new();
        for (path, item) in document["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                if !matches!(method.as_str(), "get" | "post" | "put" | "patch" | "delete") {
                    continue;
                }
                let Some(security) = operation.get("security").and_then(Value::as_array) else {
                    continue;
                };
                if !security.contains(&json!({"bearer": []}))
                    || security.contains(&json!({"apiKey": []}))
                {
                    continue;
                }
                let listed = operation.get("x-permissions").and_then(Value::as_array);
                permissions.extend(
                    listed.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned),
                );
                operations.push((method.clone(), path.clone(), operation.clone()));
            }
        }
        let created = app
            .post("/api/v1/auth/api-keys")
            .token(&session)
            .json(json!({"name": "all", "current_password": PASSWORD, "permissions": permissions}))
            .send()
            .await
            .unwrap();
        let created = created.json();
        let key = created["data"]["key"].as_str().unwrap_or_else(|| panic!("{created}")).to_owned();
        // Key dùng được (không bị chặn vì chờ duyệt hay hết hạn): từ chối bên dưới là do operation, không do key hỏng.
        let me = app.get("/api/v1/auth/me").token(&key).send().await.unwrap();
        assert_eq!(me.status_code().as_u16(), 200, "{}", me.json());

        let mut findings = Vec::new();
        for (method, path, operation) in &operations {
            let mut probe = probe(&document, method, path, operation);
            // `limit=0` (cố ý sai, cho bài kiểm quyền trước dữ liệu): ở đây gửi dữ liệu hợp lệ.
            probe.uri =
                probe.uri.replace("?limit=0&", "?").replace("?limit=0", "").replace("&limit=0", "");
            let (mut status, mut body) = send(&app, &probe, Some(&key)).await;
            // Dữ liệu mẫu chỉ điền phần bắt buộc tối thiểu (mảng rỗng): service kiểm dữ liệu trước (không lộ gì về
            // bản ghi) thì gửi lại với mỗi mảng một phần tử để tới bước kiểm key.
            if status == 422
                && body["code"] == "validation_failed"
                && let Some((_, bytes)) = probe.body.as_mut()
                && let Ok(Value::Object(mut fields)) = serde_json::from_slice::<Value>(bytes)
            {
                for value in fields.values_mut() {
                    if value.as_array().is_some_and(Vec::is_empty) {
                        *value = json!(["x"]);
                    }
                }
                *bytes = Value::Object(fields).to_string().into_bytes();
                // Thân khác thì key mới (cùng key, khác thân là `idempotency_key_reused`).
                for (name, value) in &mut probe.headers {
                    if name.eq_ignore_ascii_case("idempotency-key") {
                        *value = uuid::Uuid::new_v4().to_string();
                    }
                }
                (status, body) = send(&app, &probe, Some(&key)).await;
            }
            let code = body["code"].as_str().unwrap_or_default();
            if !(matches!(status, 401 | 403) && refuses_key(code)) {
                findings
                    .push(format!("{} {path}: answered {status} {code:?}", method.to_uppercase()));
            }
        }
        // Tài liệu không còn operation chỉ-bearer nào (vd mất bộ phân loại) thì bài dò không được xanh.
        assert!(
            operations.len() > 10,
            "only {} bearer-only operation(s) in the document",
            operations.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(findings.is_empty(), "{} finding(s):\n{}", findings.len(), findings.join("\n"));
    })
    .await
    .unwrap();
}
