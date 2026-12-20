//! Khách con bật `auth.require_mfa` (khách cha không bật): người của khách cha chưa có MFA không dùng được uỷ quyền ở
//! khách con — cài đặt của khách đích áp cả cho người vào từ ngoài; bật MFA xong thì dùng được. Cả hai database.

use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::delegation_tests::{call, chain, person, sign_in};

#[tokio::test]
async fn khach_con_bat_mfa_cho_moi_nhan_su_ap_ca_nguoi_vao_bang_uy_quyen() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id,
                          "reason": "Run the shop's customer care"});
        let (status, granted) =
            call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let (status, _) =
            call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK);

        // Quản trị viên khách con bật cài đặt ở khách con.
        let child_admin = person(&services, &chain.child, "boss@child.example").await;
        crate::testing::grant_admin(&chain.child, child_admin).await;
        crate::testing::admin_without_mfa(&chain.child).await;
        let child_boss = sign_in(&chain.app, "child", "boss@child.example").await;
        crate::support_tests::set_require_mfa(&chain.app, "child", &child_boss, "true").await;

        let (status, refused) =
            call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "mfa_enrollment_required", "{refused}");
        // Ở khách cha (không bật) vẫn dùng được role như cũ.
        let (status, _) =
            call(&chain, "GET", "/end-users", &chain.agent, Some("parent"), None).await;
        assert_eq!(status, StatusCode::OK);
        // `GET /me` nói về khách đang vào: ở khách con phải bật MFA, ở khách nhà thì không.
        let (_, me) = call(&chain, "GET", "/me", &chain.agent, Some("child"), None).await;
        assert_eq!(
            (me["data"]["access"].as_str(), me["data"]["mfa_required"].as_bool()),
            (Some("delegation"), Some(true)),
            "{me}"
        );
        let (_, me) = call(&chain, "GET", "/me", &chain.agent, Some("parent"), None).await;
        assert_eq!(me["data"]["mfa_required"], false, "{me}");
        // `GET /me/tenants`: khách con mang dấu phải bật MFA, khách nhà thì không.
        let (_, tenants) = call(&chain, "GET", "/me/tenants", &chain.agent, None, None).await;
        let flag = |access: &str| {
            tenants["data"].as_array().unwrap().iter().find(|row| row["access"] == access).unwrap()
                ["mfa_required"]
                .clone()
        };
        assert_eq!((flag("direct"), flag("delegation")), (json!(false), json!(true)), "{tenants}");

        // Đối chứng: người đó bật MFA thì vào khách con được — lần từ chối trên là do MFA.
        crate::support_tests::turn_on_totp(&chain.app, "parent", &chain.agent).await;
        let (status, listed) =
            call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let (_, me) = call(&chain, "GET", "/me", &chain.agent, Some("child"), None).await;
        assert_eq!(me["data"]["mfa_required"], false, "{me}");
        let (_, tenants) = call(&chain, "GET", "/me/tenants", &chain.agent, None, None).await;
        assert!(tenants["data"].as_array().unwrap().iter().all(|row| row["mfa_required"] == false));
    })
    .await
    .unwrap();
}

/// Role được uỷ quyền bị khách con giữ vì `auth.require_mfa`: người đó (email đã xác minh) bật yếu tố thứ hai đầu tiên
/// phải chứng minh giữ hộp thư như người bị giữ quyền ở khách nhà — người chỉ biết mật khẩu không tự bật MFA rồi dùng
/// uỷ quyền.
#[tokio::test]
async fn uy_quyen_bi_giu_vi_mfa_thi_bat_mfa_dau_can_hop_thu() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id,
                          "reason": "Run the shop's customer care"});
        let (status, granted) =
            call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let write = chain.parent.db().begin_write().await.unwrap();
        write
            .update::<crate::user::entity::UserRow>()
            .set(crate::user::entity::UserRow::EMAIL_VERIFIED_AT, Some(Timestamp::now()))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let enroll = json!({"current_password": crate::http::test_support::PASSWORD});
        // Khách con chưa bật: mật khẩu đủ (gọi rồi bỏ lượt cài dở — chưa xác nhận thì chưa bật gì).
        let (status, started) = call(
            &chain,
            "POST",
            "/me/mfa/totp",
            &chain.agent,
            Some("parent"),
            Some(enroll.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{started}");

        let child_admin = person(&services, &chain.child, "boss@child.example").await;
        crate::testing::grant_admin(&chain.child, child_admin).await;
        crate::testing::admin_without_mfa(&chain.child).await;
        let child_boss = sign_in(&chain.app, "child", "boss@child.example").await;
        crate::support_tests::set_require_mfa(&chain.app, "child", &child_boss, "true").await;
        let (status, refused) =
            call(&chain, "POST", "/me/mfa/totp", &chain.agent, Some("parent"), Some(enroll)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.mfa_enrollment_mailbox_required", "{refused}");
    })
    .await
    .unwrap();
}
