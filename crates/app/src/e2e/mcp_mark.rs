//! Dấu "qua MCP" đi hết đường trên chương trình thật: người gọi tool bằng phiên của chính mình → event → nhật ký kiểm toán.
//! Cùng việc qua REST thì không có dấu. Chạy trên cả SQLite và Postgres.

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::notifications::settle;
use super::usable::kit;

/// (`actor_kind`, `details.access`) của mọi dòng nhật ký về việc `action`, mới trước.
async fn recorded(app: &TestApp, admin: &str, action: &str) -> Vec<(Value, Value)> {
    settle(app).await;
    let uri = format!("/api/v1/audit?action={action}");
    let page = kit::expect(app, "GET", &uri, admin, None, 200).await;
    let rows = page["data"].as_array().unwrap();
    rows.iter().map(|row| (row["actor_kind"].clone(), row["details"]["access"].clone())).collect()
}

#[tokio::test]
async fn nhat_ky_thay_lenh_qua_mcp() {
    TestDatabase::run(async |test| {
        let kit::RealApp { app, admin, .. } = kit::real_app(test, &[]).await;
        let (by_hand, by_tool) = (json!(null), json!({"kind": "direct", "via": "mcp"}));

        // Tải file: event do bước hoàn tất ghi, thay người bắt đầu lượt.
        let (status, file) =
            super::file_upload::upload(&app, &admin, "hand.txt", "text/plain", b"by hand").await;
        assert_eq!(status, 200, "{file}");
        kit::upload_by_tool(&app, &admin, "tool.txt", "text/plain", b"by tool").await;
        assert_eq!(
            recorded(&app, &admin, "files.file_uploaded").await,
            [(json!("user"), by_tool.clone()), (json!("user"), by_hand.clone())]
        );

        let role = json!({"name": "by-hand", "permissions": ["auth.users.read"]});
        kit::expect(&app, "POST", "/api/v1/auth/roles", &admin, Some(role), 201).await;
        let role = json!({"name": "by-tool", "permissions": ["auth.users.read"]});
        kit::call_tool(&app, &admin, "auth.create_role", role).await;
        assert_eq!(
            recorded(&app, &admin, "auth.role_created").await,
            [(json!("user"), by_tool), (json!("user"), by_hand)]
        );
    })
    .await
    .unwrap();
}
