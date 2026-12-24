//! Lần đầu có người chứng minh giữ hộp thư của một tài khoản KHÔNG tự đăng ký (quản trị viên tạo, hay sang khi gộp khách)
//! mà email chưa ai xác minh: không đăng nhập thì nhận tài khoản và gỡ cửa vào đặt trước đó, đang đăng nhập thì không mất
//! gì; yếu tố thứ hai không bị vượt (nhà cung cấp đăng nhập: `oidc/tests/first_confirmation.rs`). Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::time::Timestamp;
use autoxide_organizations::api::OrgDirectory;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app_built, app_with, bearer, call, call_with};
use crate::registration_tests::OrgValues;
use crate::session::LoginOutcome;
use crate::testing::Services;

const ADA: &str = "ada@example.com";
const NEW: &str = "a brand new passphrase";

async fn ada(services: &Services) -> Uuid {
    let ada = services.users.find_by_email(&services.tenant, ADA).await.unwrap().unwrap();
    assert!(ada.email_verified_at.is_none());
    ada.id
}

/// Token của thư mới nhất.
fn mailed(services: &Services) -> String {
    let sent = services.mails.sent();
    let text = &sent.last().unwrap().text;
    text.split_whitespace().find(|word| word.len() == 43).unwrap().to_owned()
}

async fn link(services: &Services, user: Uuid) -> String {
    services.verifications.send_current(&services.tenant, user, Language::En).await.unwrap();
    mailed(services)
}

async fn verified(services: &Services, user: Uuid) -> bool {
    let user = services.users.get(&services.tenant, user).await.unwrap().unwrap();
    user.email_verified_at.is_some()
}

async fn enable_totp(services: &Services, user: Uuid) {
    let setup = services.mfa.start_totp(&services.tenant, user, ADA).await.unwrap();
    let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
    let code = crate::mfa::service::tests::code_at(&setup.secret, now);
    services.mfa.confirm_totp(&services.tenant, user, &code, None).await.unwrap();
}

/// Người đang đăng nhập mở link: xác minh, giữ nguyên mật khẩu, phiên; không thư đặt mật khẩu nào.
#[tokio::test]
async fn dang_dang_nhap_thi_khong_mat_gi() {
    TestDatabase::run(async |test| {
        let (app, services) = app_with(test, false).await;
        let id = ada(&services).await;
        let session = bearer(&app, ADA, PASSWORD).await;
        let body = json!({"token": link(&services, id).await});
        let confirm = "/email-verification/confirm";
        let (status, _, answer) = call(&app, "POST", confirm, Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["data"]["has_password"], true);
        assert_eq!(call(&app, "GET", "/me", Some(&session), None).await.0, StatusCode::OK);
        let resets = crate::testing::take_jobs(&services, crate::reset::SEND_RESET).await;
        assert!(resets.is_empty(), "{resets:?}");
    })
    .await
    .unwrap();
}

/// Giữ hộp thư không đủ để vượt yếu tố thứ hai: TOTP còn sau khi nhận tài khoản bằng link xác minh, và sau khi đặt lại mật khẩu.
#[tokio::test]
async fn totp_con_sau_khi_nhan_tai_khoan() {
    TestDatabase::run(async |test| {
        for by_reset in [false, true] {
            let services = crate::testing::services(test).await;
            let tenant = &services.tenant;
            let email = format!("lan-{by_reset}@example.com");
            let lan = crate::user::NewUser {
                email: email.clone(),
                name: "Lan".to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            let actor = autoxide_kernel::event::Actor::system();
            let id = services.users.create(tenant, actor, lan).await.unwrap().id;
            enable_totp(&services, id).await;
            if !by_reset {
                let token = link(&services, id).await;
                let confirmed =
                    services.verifications.confirm(Some(tenant), &token, Language::En, None).await;
                assert!(confirmed.unwrap().1.email_verified_at.is_some());
                assert!(services.sessions.login(tenant, &email, PASSWORD, None).await.is_err());
            }
            let job = crate::reset::ResetJob {
                email: email.clone(),
                realm: autoxide_kernel::access::Realm::Staff,
                language: "en".to_owned(),
            };
            services.resets.send(tenant, &job).await.unwrap();
            let token = mailed(&services);
            services.resets.confirm(Some(tenant), &token, NEW.to_owned()).await.unwrap();
            let outcome = services.sessions.login(tenant, &email, NEW, None).await.unwrap();
            assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }), "by_reset {by_reset}");
        }
    })
    .await
    .unwrap();
}

/// Passkey là yếu tố thứ hai duy nhất của role đòi MFA: link mở mà không đăng nhập không gỡ nó, cũng không coi email là đã
/// xác minh (nhà cung cấp đăng nhập chưa liên kết); link còn dùng được khi đăng nhập.
#[tokio::test]
async fn passkey_bat_buoc_thi_phai_dang_nhap_de_xac_minh() {
    TestDatabase::run(async |test| {
        let (_, services) = app_with(test, false).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        crate::session::grant_mfa_role_and_passkey(&services, id).await;
        let token = link(&services, id).await;
        let refused =
            services.verifications.confirm(Some(tenant), &token, Language::En, None).await;
        assert_eq!(refused.unwrap_err().code(), "auth.verification_sign_in_required");
        assert!(!verified(&services, id).await);
        assert!(crate::role::passkey_required(tenant, id, false).await.unwrap(), "passkey còn");

        let holder = crate::testing::signed_in(&services, id).await;
        let confirmed = services
            .verifications
            .confirm(Some(tenant), &token, Language::En, Some(&holder))
            .await
            .unwrap();
        assert!(confirmed.1.email_verified_at.is_some());
        assert!(crate::role::passkey_required(tenant, id, false).await.unwrap(), "passkey còn");
    })
    .await
    .unwrap();
}

/// Khách chỉ cho đăng nhập qua nhà cung cấp và tài khoản đang vào bằng nó: link mở mà không đăng nhập không gỡ liên kết
/// đó. Nhà cung cấp đã tắt thì không phải đường vào: nhận tài khoản như thường.
#[tokio::test]
async fn chi_dang_nhap_qua_nha_cung_cap_thi_lien_ket_con() {
    use crate::oidc::{identity::IdentityRow, provider::ProviderRow};
    TestDatabase::run(async |test| {
        let orgs = Arc::new(OrgValues::default());
        let provided: Arc<dyn OrgDirectory> = orgs.clone();
        let (app, services) =
            app_built(test, false, |builder| builder.provide::<dyn OrgDirectory>(provided)).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        let (tenant_id, now) = (TenantKey::new(tenant.id()), Timestamp::now());
        let provider = ProviderRow {
            tenant_id,
            id: Uuid::now_v7(),
            slug: "idp".to_owned(),
            kind: "oidc".to_owned(),
            name: "Company".to_owned(),
            issuer: Some("https://idp.example.com".to_owned()),
            client_id: "app".to_owned(),
            client_secret: String::new(),
            scopes: "openid".to_owned(),
            redirect_uris: "[]".to_owned(),
            allowed_email_domains: None,
            allow_signup: false,
            realm: "staff".to_owned(),
            default_org_id: None,
            default_role_id: None,
            enabled: true,
            created_at: now,
            updated_at: now,
            configured_by: None,
        };
        let external = crate::oidc::identity::External {
            subject: "s-1".to_owned(),
            email: Some(ADA.to_owned()),
            email_verified: true,
            name: None,
        };
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(provider.clone()).exec().await.unwrap();
        crate::oidc::identity::insert(&write, tenant, id, provider.id, &external, false)
            .await
            .unwrap();
        write.commit().await.unwrap();
        let body = json!({"token": link(&services, id).await});
        orgs.set(tenant.id(), "auth.sso_only", json!(true));
        let confirm = async || {
            let path = "/email-verification/confirm";
            let home = [("autoxide-tenant", "default")];
            let (status, _, body) = call_with(&app, "POST", path, &home, Some(body.clone())).await;
            (status, body["code"].as_str().unwrap_or_default().to_owned())
        };
        let refused = (StatusCode::FORBIDDEN, "auth.verification_sign_in_required".to_owned());
        assert_eq!(confirm().await, refused);
        assert!(!verified(&services, id).await);
        let linked = async || {
            let read = tenant.db().read_latest();
            read.find::<IdentityRow>().filter(IdentityRow::USER_ID.eq(id)).count().await.unwrap()
        };
        assert_eq!(linked().await, 1);

        let write = tenant.db().begin_write().await.unwrap();
        write.update::<ProviderRow>().set(ProviderRow::ENABLED, false).exec().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(confirm().await.0, StatusCode::OK);
        assert!(verified(&services, id).await);
        assert_eq!(linked().await, 0);
    })
    .await
    .unwrap();
}
