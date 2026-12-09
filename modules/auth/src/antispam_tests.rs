//! Chống spam ở endpoint công khai của `auth` (`AUTOXIDE_AUTH_ANTISPAM=true`): thiếu, sai, hết hạn hay khác form thì
//! bị chặn bằng lỗi `antispam.*`; đúng thì qua; gửi lại cùng token thì không làm gì thêm. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Realm;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::antispam::{AntispamConfig, ChallengeKind, SpamGuard};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::antispam::{Form, FormProof, PublicForms};
use crate::http::test_support::{app_built, call};
use crate::testing::{Services, take_jobs};

const PASSWORD: &str = "a long and unusual passphrase";

/// App bật chống spam; không chờ thời gian điền form tối thiểu; bật link đăng nhập.
async fn app(test: &TestDatabase) -> (TestApp, Services) {
    app_built(test, true, |builder| {
        builder
            .setting("AUTOXIDE_AUTH_ANTISPAM", "true")
            .setting("AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS", "0")
            .setting("AUTOXIDE_AUTH_LOGIN_LINK", "true")
    })
    .await
}

/// Token form mới cho `scope`.
async fn form_token(app: &TestApp, scope: &str) -> String {
    let path = format!("/api/v1/antispam/token?scope={scope}");
    let answer = app.request(Method::GET, &path).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK);
    let body: Value = serde_json::from_slice(answer.body()).unwrap();
    body["data"]["token"].as_str().unwrap().to_owned()
}

/// `body` kèm `form_token` (nếu có).
fn with_token(mut body: Value, token: Option<&str>) -> Value {
    if let Some(token) = token {
        body["form_token"] = json!(token);
    }
    body
}

#[tokio::test]
async fn dang_ky_can_token_form_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = &services.tenant;
        let body = |email: &str| json!({"email": email, "name": "Ann", "password": PASSWORD, "realm": "end_user"});

        let (status, _, missing) = call(&app, "POST", "/registrations", None, Some(body("ann@example.com"))).await;
        assert_eq!((status, missing["code"].as_str()), (StatusCode::BAD_REQUEST, Some("antispam.token_missing")));
        let (status, _, wrong) = call(&app, "POST", "/registrations", None, Some(with_token(body("ann@example.com"), Some("x.y")))).await;
        assert_eq!((status, wrong["code"].as_str()), (StatusCode::BAD_REQUEST, Some("antispam.token_invalid")));
        // Token của form khác không dùng được ở đây.
        let other = form_token(&app, Form::PasswordReset.scope()).await;
        let (status, _, other) = call(&app, "POST", "/registrations", None, Some(with_token(body("ann@example.com"), Some(&other)))).await;
        assert_eq!((status, other["code"].as_str()), (StatusCode::BAD_REQUEST, Some("antispam.token_invalid")));
        let find = async |email: &str| services.users.find_by_email_in(tenant, Realm::EndUser, email).await.unwrap();
        assert!(find("ann@example.com").await.is_none(), "bị chặn thì không tạo gì");

        // Token được giữ trước khi kiểm mật khẩu (không hash lại cho mỗi lần gửi lại): đầu vào sai cũng tiêu
        // token, lần sửa sau gửi kèm token mới.
        let used = form_token(&app, Form::Registration.scope()).await;
        let mut weak = with_token(body("ann@example.com"), Some(&used));
        weak["password"] = json!("short");
        let (status, _, _) = call(&app, "POST", "/registrations", None, Some(weak)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _, _) = call(&app, "POST", "/registrations", None, Some(with_token(body("ann@example.com"), Some(&used)))).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(find("ann@example.com").await.is_none(), "token đã tiêu ở lần sai");
        let token = form_token(&app, Form::Registration.scope()).await;
        let (status, _, _) = call(&app, "POST", "/registrations", None, Some(with_token(body("ann@example.com"), Some(&token)))).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(find("ann@example.com").await.is_some());

        // Gửi lại cùng token: trả lời như lần đầu, không tạo tài khoản nào nữa.
        let (status, _, again) = call(&app, "POST", "/registrations", None, Some(with_token(body("bob@example.com"), Some(&token)))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{again}");
        assert!(find("bob@example.com").await.is_none(), "token đã dùng");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quen_mat_khau_va_link_dang_nhap_can_token_form() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        for (path, form, kind) in [
            ("/password-reset", Form::PasswordReset, crate::reset::SEND_RESET),
            ("/login/link", Form::LoginLink, crate::login_link::SEND_LOGIN_LINK),
        ] {
            let body = json!({"email": "ada@example.com"});
            let (status, _, missing) = call(&app, "POST", path, None, Some(body.clone())).await;
            assert_eq!(missing["code"], "antispam.token_missing", "{path}");
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let other = form_token(&app, Form::Registration.scope()).await;
            let (_, _, other) =
                call(&app, "POST", path, None, Some(with_token(body.clone(), Some(&other)))).await;
            assert_eq!(other["code"], "antispam.token_invalid", "{path}");
            assert!(
                take_jobs(&services, kind).await.is_empty(),
                "{path}: bị chặn thì không xếp mail"
            );

            let token = form_token(&app, form.scope()).await;
            let (status, _, _) =
                call(&app, "POST", path, None, Some(with_token(body.clone(), Some(&token)))).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{path}");
            assert_eq!(take_jobs(&services, kind).await.len(), 1, "{path}");
            // Gửi lại: 202 như lần đầu, không mail thứ hai.
            let (status, _, _) =
                call(&app, "POST", path, None, Some(with_token(body, Some(&token)))).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{path}");
            assert!(take_jobs(&services, kind).await.is_empty(), "{path}: token đã dùng");
        }
    })
    .await
    .unwrap();
}

/// Hai request cùng lúc với cùng một token: đúng một request được làm (một mail), bên kia trả lời như đã nhận.
#[tokio::test]
async fn cung_token_gui_dong_thoi_chi_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let token = form_token(&app, Form::PasswordReset.scope()).await;
        let body = with_token(json!({"email": "ada@example.com"}), Some(&token));
        let send = || call(&app, "POST", "/password-reset", None, Some(body.clone()));
        let (a, b, c, d) = tokio::join!(send(), send(), send(), send());
        for (status, _, answer) in [a, b, c, d] {
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        }
        assert_eq!(take_jobs(&services, crate::reset::SEND_RESET).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Tắt (mặc định): không cần token, như trước.
#[tokio::test]
async fn tat_thi_khong_can_token() {
    TestDatabase::run(async |test| {
        let (app, _) = app_built(test, true, |builder| builder).await;
        let body = json!({"email": "ann@example.com", "name": "Ann", "password": PASSWORD});
        let (status, _, answer) = call(&app, "POST", "/registrations", None, Some(body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        let (status, _, _) =
            call(&app, "POST", "/password-reset", None, Some(json!({"email": "ann@example.com"})))
                .await;
        assert_eq!(status, StatusCode::ACCEPTED);
    })
    .await
    .unwrap();
}

/// Bộ kiểm dựng tay trên database của test (không chờ thời gian điền form).
fn forms(services: &Services, challenge: ChallengeKind) -> (PublicForms, Arc<SpamGuard>) {
    let config = AntispamConfig::default().min_fill(std::time::Duration::ZERO).challenge(challenge);
    let guard = Arc::new(SpamGuard::new(SecretKey::new(services.database.clone(), None), config));
    (PublicForms::new(Some(guard.clone())), guard)
}

/// Nhận lời mời khi chưa đăng nhập: cần token form; token dùng một lần (`auth.form_token_used`); người đã đăng nhập
/// không cần token.
#[tokio::test]
async fn nhan_loi_moi_can_token_form() {
    use crate::invitation::Accepter;

    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let (forms, guard) = forms(&services, ChallengeKind::None);
        let mut invitations = crate::invitation::tests::invitations(&services);
        invitations.forms = forms;
        let boss = crate::invitation::tests::admin(&services).await;
        let role = crate::invitation::tests::role(&services, &["auth.users.read"]).await;
        let invite = async |email: &str| {
            let input = crate::invitation::tests::invite(email, role);
            invitations.create(tenant, Some(&boss), input, Language::En).await.unwrap();
            crate::invitation::tests::deliver(&services, &invitations).await
        };
        let first = invite("new@example.com").await;
        let anonymous = |token: Option<&'static str>| Accepter {
            proof: FormProof { token, ..Default::default() },
            ..Default::default()
        };
        let missing = invitations.accept(Some(tenant), &first, None, None, anonymous(None)).await;
        assert_eq!(missing.err().unwrap().code(), "antispam.token_missing");
        let wrong =
            invitations.accept(Some(tenant), &first, None, None, anonymous(Some("x.y"))).await;
        assert_eq!(wrong.err().unwrap().code(), "antispam.token_invalid");

        let token: &'static str =
            guard.issue(tenant, Form::Invitation.scope()).await.unwrap().token.leak();
        let accepted =
            invitations.accept(Some(tenant), &first, None, None, anonymous(Some(token))).await;
        assert!(accepted.unwrap().tokens.is_some());
        // Cùng token cho một lời mời khác: đã dùng.
        let second = invite("other@example.com").await;
        let replay =
            invitations.accept(Some(tenant), &second, None, None, anonymous(Some(token))).await;
        assert_eq!(replay.err().unwrap().code(), "auth.form_token_used");
        let fresh: &'static str =
            guard.issue(tenant, Form::Invitation.scope()).await.unwrap().token.leak();
        assert!(
            invitations
                .accept(Some(tenant), &second, None, None, anonymous(Some(fresh)))
                .await
                .is_ok()
        );

        // Người đã đăng nhập nhận bằng tài khoản sẵn có: không cần token form.
        let dan = crate::user::NewUser {
            email: "dan@example.com".to_owned(),
            name: "Dan".to_owned(),
            password: None,
        };
        let dan = services.users.create(tenant, Actor::system(), dan).await.unwrap();
        let third = invite("dan@example.com").await;
        let me = autoxide_kernel::access::Principal::new(dan.id, []).in_tenant(tenant.id());
        let signed_in = Accepter { principal: Some(&me), ..Default::default() };
        assert!(invitations.accept(Some(tenant), &third, None, None, signed_in).await.is_ok());
    })
    .await
    .unwrap();
}

/// Có đề ALTCHA: token mà không gửi lời giải, hay lời giải sai, bị chặn.
#[tokio::test]
async fn de_altcha_thieu_hay_sai_bi_chan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let (forms, guard) = forms(&services, ChallengeKind::Altcha { cost: 10 });
        let scope = Form::PasswordReset.scope();
        let issued = guard.issue(tenant, scope).await.unwrap();
        assert!(issued.challenge.is_some());
        let proof = |challenge| FormProof { token: Some(&issued.token), challenge, client: None };
        let missing = forms.check(tenant, Form::PasswordReset, proof(None), None).await;
        assert_eq!(missing.err().unwrap().code(), "antispam.challenge_required");
        let wrong = forms
            .check(tenant, Form::PasswordReset, proof(Some("bm90LWEtc29sdXRpb24=")), None)
            .await;
        assert_eq!(wrong.err().unwrap().code(), "antispam.challenge_failed");
    })
    .await
    .unwrap();
}
