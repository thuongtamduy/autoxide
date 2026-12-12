//! Tool MCP của nâng quyền đúng lúc, tài khoản khẩn cấp, gửi lại mail xác minh và ngôn ngữ mail của lời mời: cùng
//! service với REST, thiếu permission thì không thấy tool, khách khác không thấy dữ liệu khách nhà. Cả SQLite và
//! Postgres.

use autoxide_kernel::event::Actor;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::json;

use super::admin_tests::{boss, refused, run};
use super::read_tools_tests::admin_in;
use crate::activation_tests::{activation, eligible_ada};
use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, app_built, bearer, call};
use crate::invitation::{InvitationJob, SEND_INVITATION};
use crate::testing::take_jobs;
use crate::user::NewUser;

#[tokio::test]
async fn tool_kich_hoat_role_va_tai_khoan_khan_cap() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, false).await;
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let mine = app.mcp(ada.trim_start_matches("Bearer ")).await.unwrap();

        // Lý do quá ngắn và quá trần: một lần báo cả hai, như REST.
        let bad = json!({"role_id": role_id, "org_id": tenant.id().as_uuid(), "reason": "now", "minutes": 61});
        let answer = mine.call_tool(tool("auth.activate_role", bad)).await.unwrap();
        assert_eq!(refused(&answer), "validation_failed");
        let active = run(&mine, "auth.activate_role", activation(&role_id, &tenant, 30)).await;
        assert_eq!(active["data"]["status"], "active", "{active}");
        let id = active["data"]["id"].as_str().unwrap().to_owned();
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::OK);

        let listed = run(&mine, "auth.list_my_role_activations", json!({"count": true})).await;
        assert_eq!(listed["data"][0]["id"], json!(id), "{listed}");
        assert_eq!(listed["pagination"]["total"], 1, "{listed}");
        let got = run(&mine, "auth.get_my_role_activation", json!({"id": id})).await;
        assert_eq!(got["data"]["reason"], "Check who signed up this week", "{got}");

        // Quản trị viên thấy lần kích hoạt của cả khách, lọc theo người.
        let client = app.mcp(admin.trim_start_matches("Bearer ")).await.unwrap();
        let all = run(&client, "auth.list_role_activations", json!({"user_id": ada_id})).await;
        assert_eq!(all["data"][0]["id"], json!(id), "{all}");
        assert!(all["pagination"].is_object(), "{all}");
        // Người khác không thấy lần kích hoạt của ada là của mình.
        let answer = client.call_tool(tool("auth.get_my_role_activation", json!({"id": id}))).await.unwrap();
        assert_eq!(refused(&answer), "auth.role_activation_not_found");

        let ended = run(&mine, "auth.end_my_role_activation", json!({"id": id})).await;
        assert_eq!(ended["data"]["status"], "ended", "{ended}");
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Tài khoản khẩn cấp: đánh dấu, rồi bỏ dấu.
        let glass = NewAccount {
            email: "glass@example.com".to_owned(),
            name: "Break glass".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let glass = Accounts::create(services.users.as_ref(), &tenant, glass).await.unwrap();
        let answer = client
            .call_tool(tool("auth.mark_emergency_account", json!({"id": ada_id})))
            .await
            .unwrap();
        assert_eq!(refused(&answer), "auth.emergency_needs_admin");
        let marked = run(&client, "auth.mark_emergency_account", json!({"id": glass.id})).await;
        assert_eq!(marked["data"], json!({"user_id": glass.id, "emergency": true}), "{marked}");
        let listed = run(&client, "auth.list_emergency_accounts", json!({})).await;
        assert_eq!(listed["data"][0]["user_id"], json!(glass.id), "{listed}");
        run(&client, "auth.unmark_emergency_account", json!({"id": glass.id})).await;
        let listed = run(&client, "auth.list_emergency_accounts", json!({})).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
    })
    .await
    .unwrap();
}

/// API key không thấy tool cần phiên đăng nhập (kích hoạt, kết thúc sớm, khẩn cấp, gửi lại mail của mình).
#[tokio::test]
async fn tool_can_phien_an_voi_api_key() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, _) = boss(&app, &services).await;
        let body = json!({"name": "agent", "permissions": ["auth.users.read", "auth.users.manage"], "current_password": PASSWORD});
        let (status, _, made) = call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let key = app.mcp(made["data"]["key"].as_str().unwrap()).await.unwrap();
        let names: Vec<String> =
            key.list_all_tools().await.unwrap().iter().map(|tool| tool.name.to_string()).collect();
        assert!(names.contains(&"auth.list_role_activations".to_owned()), "{names:?}");
        for hidden in [
            "auth.activate_role",
            "auth.end_my_role_activation",
            "auth.mark_emergency_account",
            "auth.unmark_emergency_account",
            "auth.resend_email_verification",
        ] {
            assert!(!names.contains(&hidden.to_owned()), "{hidden}: {names:?}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_gui_lai_mail_xac_minh_theo_ngon_ngu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (_, client) = boss(&app, &services).await;
        let tenant = services.tenant.clone();
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;

        // Quản trị viên gửi lại cho ada, bằng tiếng Việt.
        let sent = run(
            &client,
            "auth.resend_user_email_verification",
            json!({"id": ada, "language": "vi"}),
        )
        .await;
        assert_eq!(sent["data"]["queued"], true, "{sent}");
        let mail = services.mails.to("ada@example.com").pop().unwrap();
        assert_eq!(mail.subject, "Xác nhận địa chỉ email");

        // Tự gửi lại cho mình, không nêu ngôn ngữ: theo ngôn ngữ của tài khoản.
        let bob = NewUser {
            email: "bob@example.com".to_owned(),
            name: "Bob".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create(&tenant, Actor::system(), bob).await.unwrap();
        let bob = bearer(&app, "bob@example.com", PASSWORD).await;
        let (status, _, _) =
            call(&app, "PATCH", "/me", Some(&bob), Some(json!({"locale": "vi"}))).await;
        assert_eq!(status, StatusCode::OK);
        let own = app.mcp(bob.trim_start_matches("Bearer ")).await.unwrap();
        run(&own, "auth.resend_email_verification", json!({})).await;
        let mail = services.mails.to("bob@example.com").pop().unwrap();
        assert_eq!(mail.subject, "Xác nhận địa chỉ email");
        // Không nêu, tài khoản không đặt ngôn ngữ: tiếng Anh.
        let carl = NewUser {
            email: "carl@example.com".to_owned(),
            name: "Carl".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create(&tenant, Actor::system(), carl).await.unwrap();
        let carl = bearer(&app, "carl@example.com", PASSWORD).await;
        let own = app.mcp(carl.trim_start_matches("Bearer ")).await.unwrap();
        run(&own, "auth.resend_email_verification", json!({})).await;
        let mail = services.mails.to("carl@example.com").pop().unwrap();
        assert_eq!(mail.subject, "Confirm your email address");
    })
    .await
    .unwrap();
}

/// `create_invitation` chọn ngôn ngữ mail như REST: theo `language`, không nêu thì theo tài khoản người mời, không có
/// thì tiếng Anh.
#[tokio::test]
async fn tool_tao_loi_moi_theo_ngon_ngu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, client) = boss(&app, &services).await;
        let body = json!({"name": "editor", "permissions": ["notes.write"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role = role["data"]["id"].clone();
        let languages = async || -> Vec<String> {
            take_jobs(&services, SEND_INVITATION)
                .await
                .iter()
                .map(|payload| serde_json::from_str::<InvitationJob>(payload).unwrap().language)
                .collect()
        };

        let invite = |email: &str| json!({"email": email, "role_ids": [role]});
        run(&client, "auth.create_invitation", invite("a@example.com")).await;
        assert_eq!(languages().await, ["en"]);
        let mut chosen = invite("b@example.com");
        chosen["language"] = json!("vi");
        run(&client, "auth.create_invitation", chosen).await;
        assert_eq!(languages().await, ["vi"]);
        let (status, _, _) =
            call(&app, "PATCH", "/me", Some(&session), Some(json!({"locale": "vi"}))).await;
        assert_eq!(status, StatusCode::OK);
        run(&client, "auth.create_invitation", invite("c@example.com")).await;
        assert_eq!(languages().await, ["vi"]);
    })
    .await
    .unwrap();
}

/// Quản trị viên khách khác không thấy lần kích hoạt, không đánh dấu khẩn cấp, không gửi mail cho người của khách
/// nhà.
#[tokio::test]
async fn tool_kich_hoat_khan_cap_va_mail_khong_cham_khach_khac() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| builder.tenant("other")).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, false).await;
        let mine = app.mcp(ada.trim_start_matches("Bearer ")).await.unwrap();
        let active = run(&mine, "auth.activate_role", activation(&role_id, &tenant, 30)).await;
        let id = active["data"]["id"].as_str().unwrap().to_owned();
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let client = app.mcp(admin.trim_start_matches("Bearer ")).await.unwrap();
        let all = run(&client, "auth.list_role_activations", json!({})).await;
        assert_eq!(all["data"].as_array().unwrap().len(), 1, "{all}");
        let root =
            services.users.find_by_email(&tenant, "root@example.com").await.unwrap().unwrap().id;

        let other = app.tenant("other").await.unwrap();
        let (_, token) = admin_in(&services, &app, &other, "other").await;
        let stranger = app.mcp(&token).await.unwrap();
        let all = run(&stranger, "auth.list_role_activations", json!({})).await;
        assert!(all["data"].as_array().unwrap().is_empty(), "{all}");
        let answer = stranger
            .call_tool(tool("auth.get_my_role_activation", json!({"id": id})))
            .await
            .unwrap();
        assert_eq!(refused(&answer), "auth.role_activation_not_found");
        let answer = stranger
            .call_tool(tool("auth.mark_emergency_account", json!({"id": root})))
            .await
            .unwrap();
        assert_eq!(refused(&answer), "auth.user_not_found");
        let before = services.mails.to("ada@example.com").len();
        let answer = stranger
            .call_tool(tool("auth.resend_user_email_verification", json!({"id": ada_id})))
            .await
            .unwrap();
        assert_eq!(refused(&answer), "auth.user_not_found");
        assert_eq!(services.mails.to("ada@example.com").len(), before);
    })
    .await
    .unwrap();
}
