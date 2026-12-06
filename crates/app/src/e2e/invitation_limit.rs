//! Nhận lời mời khi gói đã hết chỗ nhân sự (`auth.members`, kiểm thử bảo mật vòng 2): bị từ chối thì KHÔNG ghi gì —
//! không tạo tài khoản, không lưu mật khẩu (đăng nhập bằng nó không được), không tiêu token (gói thêm chỗ rồi nhận
//! lại bằng chính token đó được). Chạy trên cả SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, limit_exceeded,
};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use super::usable::kit::{ANONYMOUS, drain, expect, login_in, mail_param, mails_to, owner_of};

/// Gói giả: không giới hạn gì, trừ `auth.members` khi `full`.
struct Plan {
    full: AtomicBool,
}

#[async_trait::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::unrestricted()))
    }

    async fn reserve(&self, _: TenantId, limit: &Limit, _: i64, _: &str) -> Result<(), Error> {
        if limit.key() == "auth.members" && self.full.load(Ordering::SeqCst) {
            return Err(limit_exceeded("auth.members", 0, 0));
        }
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn goi_tu_choi_thi_khong_luu_mat_khau_khong_tieu_token() {
    TestDatabase::run(async |test| {
        let plan = Arc::new(Plan { full: AtomicBool::new(false) });
        let dir = std::env::temp_dir().join(format!("autoxide-invite-{}", uuid::Uuid::now_v7()));
        let mail_dir = dir.join("mail");
        let provided: Arc<dyn Entitlements> = plan.clone();
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &mail_dir.display().to_string())
            .setting("AUTOXIDE_AUTH_INVITATION_URL", "https://app.example.com/invite?token={token}")
            // Khách mặc định không chịu gói: thử trên một khách khác.
            .tenant("acme")
            .provide::<dyn Entitlements>(provided);
        // Module `plans` cũng công bố `dyn Entitlements` (một hợp đồng một bên cung cấp): gói giả thay nó.
        for module in
            crate::modules::all().into_iter().filter(|module| module.manifest().name() != "plans")
        {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let admin = owner_of(&app, "acme").await;

        let body = json!({"name": "helper", "permissions": ["content.read"]});
        let role = expect(&app, "POST", "/api/v1/auth/roles", &admin, Some(body), 201).await;
        let body = json!({"email": "lan@example.com", "role_ids": [role["data"]["id"]]});
        expect(&app, "POST", "/api/v1/auth/invitations", &admin, Some(body), 201).await;
        drain(&app).await;
        let mail = mails_to(&mail_dir, "lan@example.com").pop().unwrap();
        let token = mail_param(&mail, "token");

        // Gói hết chỗ: từ chối, và không ghi gì.
        plan.full.store(true, Ordering::SeqCst);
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

        // Gói thêm chỗ: chính token đó vẫn dùng được (không bị tiêu lúc bị từ chối).
        plan.full.store(false, Ordering::SeqCst);
        let accepted =
            expect(&app, "POST", "/api/v1/auth/invitations/accept", ANONYMOUS, Some(accept), 200)
                .await;
        assert!(accepted["data"]["user_id"].is_string(), "{accepted}");
        login_in(&app, "acme", "lan@example.com", password).await;
    })
    .await
    .unwrap();
}
