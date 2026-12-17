//! Tool MCP số điện thoại gọi qua app thật bằng `McpClient`: chủ tài khoản thêm số (mã qua SMS giả), xác nhận, xoá;
//! quản trị viên xem, đặt, xoá số của người khác. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_testkit::{FakeSmsSender, TestDatabase};
use serde_json::json;

use crate::http::test_support::{PASSWORD, app_built, bearer};
use crate::tools::admin_tests::{boss, run};

const NUMBER: &str = "+84912345678";

#[tokio::test]
async fn tool_so_dien_thoai_cua_toi_va_cua_quan_tri() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let sender: Arc<dyn SmsSender> = sms.clone();
        let (app, services) =
            app_built(test, false, |builder| builder.provide::<dyn SmsSender>(sender)).await;
        let tenant = services.tenant.clone();
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let session = bearer(&app, "ada@example.com", PASSWORD).await;
        let own = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();

        // Chủ tài khoản: thêm số, nhập mã gửi qua SMS, rồi xoá.
        let started = run(&own, "auth.start_phone_verification", json!({"phone": NUMBER})).await;
        assert_eq!(started["data"]["pending_phone"], NUMBER, "{started}");
        let code: String = sms.last_text(NUMBER).unwrap().chars().take(6).collect();
        let confirmed = run(&own, "auth.confirm_phone", json!({"code": code})).await;
        assert_eq!(confirmed["data"]["phone"], NUMBER, "{confirmed}");
        let removed = run(&own, "auth.remove_phone", json!({})).await;
        assert_eq!(removed["data"]["removed"], true, "{removed}");

        // Quản trị viên: đặt số đã xác minh, xem, xoá.
        let (_, admin) = boss(&app, &services).await;
        let set = run(&admin, "auth.set_user_phone", json!({"id": ada, "phone": NUMBER})).await;
        assert_eq!(set["data"]["verified_by"], "administrator", "{set}");
        let seen = run(&admin, "auth.get_user_phone", json!({"id": ada})).await;
        assert_eq!(seen["data"]["phone"], NUMBER, "{seen}");
        let removed = run(&admin, "auth.remove_user_phone", json!({"id": ada})).await;
        assert_eq!(removed["data"]["removed"], true, "{removed}");
        let seen = run(&admin, "auth.get_user_phone", json!({"id": ada})).await;
        assert!(seen["data"]["phone"].is_null(), "{seen}");
    })
    .await
    .unwrap();
}
