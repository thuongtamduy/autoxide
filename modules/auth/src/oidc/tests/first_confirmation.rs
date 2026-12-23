//! Tài khoản có sẵn mà email chưa ai xác minh: nhà cung cấp đăng nhập chỉ liên kết sau khi chủ hộp thư nhận tài khoản.
//! Cả SQLite và Postgres.

use super::*;
use crate::session::LoginOutcome;
use autoxide_kernel::i18n::Language;

const ADA: &str = "ada@example.com";

/// Mật khẩu và phiên đặt trước khi hộp thư được xác nhận hết dùng, rồi nhà cung cấp đăng nhập mới tự liên kết: từ đó chỉ
/// người giữ hộp thư vào được. Trước đó nhà cung cấp không liên kết.
#[tokio::test]
async fn nhan_tai_khoan_roi_nha_cung_cap_moi_lien_ket() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        provider(&app, &admin, oidc_body(&fake, "idp", false)).await;
        let tenant = &services.tenant;
        let id = services.users.find_by_email(tenant, ADA).await.unwrap().unwrap().id;
        let early = services.sessions.login(tenant, ADA, PASSWORD, None).await.unwrap();
        let LoginOutcome::Tokens(early) = early else { panic!("no second step") };
        let enter =
            async || sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-1", ADA, true)).await;
        let (_, body) = enter().await;
        assert_eq!(body["code"], "auth.oidc_link_required");

        services.verifications.send_current(tenant, id, Language::En).await.unwrap();
        let text = services.mails.sent().last().unwrap().text.clone();
        let token = text.split_whitespace().find(|word| word.len() == 43).unwrap();
        services.verifications.confirm(Some(tenant), token, Language::En, None).await.unwrap();
        assert!(services.sessions.login(tenant, ADA, PASSWORD, None).await.is_err());
        assert!(services.sessions.refresh(Some(tenant), &early.refresh_token).await.is_err());
        let (status, body) = enter().await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let access = body["data"]["access_token"].as_str().unwrap();
        assert_eq!(me(&app, access).await["id"], json!(id));
    })
    .await
    .unwrap();
}
