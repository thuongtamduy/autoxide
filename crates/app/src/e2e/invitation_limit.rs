//! Nhận lời mời khi gói đã hết chỗ nhân sự (`auth.members`, kiểm thử bảo mật vòng 2): bị từ chối thì KHÔNG ghi gì —
//! không tạo tài khoản, không lưu mật khẩu (đăng nhập bằng nó không được), không tiêu token (gói thêm chỗ rồi nhận
//! lại bằng chính token đó được). Chạy trên cả SQLite và Postgres.
//!
//! Gói thật của kernel (gói là dữ liệu): nhân sự nền tảng gán gói `team` (1 chỗ nhân sự, đã có chủ khách) cho khách,
//! rồi nới bằng mức riêng của khách.

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use super::usable::kit::{
    ANONYMOUS, drain, expect, login_in, mail_param, mails_to, owner_of, real_admin,
};

#[tokio::test]
async fn goi_tu_choi_thi_khong_luu_mat_khau_khong_tieu_token() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-invite-{}", uuid::Uuid::now_v7()));
        let mail_dir = dir.join("mail");
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &mail_dir.display().to_string())
            .setting("AUTOXIDE_AUTH_INVITATION_URL", "https://app.example.com/invite?token={token}")
            // Khách mặc định không chịu gói: thử trên một khách khác.
            .tenant("acme");
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let admin = owner_of(&app, "acme").await;
        let platform = real_admin(&app).await;

        let body = json!({"name": "helper", "permissions": ["audit.read"]});
        let role = expect(&app, "POST", "/api/v1/auth/roles", &admin, Some(body), 201).await;
        let body = json!({"email": "lan@example.com", "role_ids": [role["data"]["id"]]});
        expect(&app, "POST", "/api/v1/auth/invitations", &admin, Some(body), 201).await;
        drain(&app).await;
        let mail = mails_to(&mail_dir, "lan@example.com").pop().unwrap();
        let token = mail_param(&mail, "token");

        // Gói hết chỗ (chủ khách đã chiếm chỗ duy nhất): từ chối, và không ghi gì.
        let body = json!({"code": "team", "name": "Team", "limits": {"auth.members": 1}});
        expect(&app, "POST", "/api/v1/kernel/plans", &platform, Some(body), 201).await;
        let assign = json!({"plan": "team"});
        let path = "/api/v1/kernel/tenants/acme/plan";
        let status = expect(&app, "PUT", path, &platform, Some(assign), 200).await;
        let members = status["data"]["limits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|limit| limit["key"] == "auth.members")
            .cloned()
            .unwrap();
        assert_eq!(members["used"], 1, "{status}");
        let password = "lan's long enough password";
        let accept = json!({"token": token, "name": "Lan", "password": password});
        let refused = expect(
            &app,
            "POST",
            "/api/v1/auth/invitations/accept",
            ANONYMOUS,
            Some(accept.clone()),
            403,
        )
        .await;
        assert_eq!(refused["code"], "limit_exceeded", "{refused}");
        let credentials = json!({"email": "lan@example.com", "password": password});
        let answer = app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", "acme")
            .json(credentials)
            .send()
            .await
            .unwrap();
        assert_eq!(
            answer.status_code().as_u16(),
            401,
            "mật khẩu không được lưu: {}",
            answer.text()
        );
        let users = expect(&app, "GET", "/api/v1/auth/users?search=lan", &admin, None, 200).await;
        assert_eq!(users["data"].as_array().unwrap().len(), 0, "{users}");

        // Khách được thêm chỗ (mức riêng thay mức của gói): chính token đó vẫn dùng được (không bị tiêu lúc bị từ chối).
        let more = json!({"plan": "team", "limits": {"auth.members": 5}});
        expect(&app, "PUT", path, &platform, Some(more), 200).await;
        let accepted =
            expect(&app, "POST", "/api/v1/auth/invitations/accept", ANONYMOUS, Some(accept), 200)
                .await;
        assert!(accepted["data"]["user_id"].is_string(), "{accepted}");
        login_in(&app, "acme", "lan@example.com", password).await;
    })
    .await
    .unwrap();
}
