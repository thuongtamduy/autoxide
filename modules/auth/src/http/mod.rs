//! Endpoint REST của module `auth`, dưới `/api/v1/auth`. Handler chỉ lấy dữ liệu
//! vào, gọi service và trả envelope; mọi logic nằm ở service.

mod account;
pub(crate) mod activations;
pub(crate) mod api_key_rotation;
pub(crate) mod api_keys;
pub(crate) mod delegations;
pub(crate) mod email;
pub(crate) mod end_users;
pub(crate) mod guardrails;
pub(crate) mod identity_verification;
pub(crate) mod invitations;
mod login_link;
pub(crate) mod memberships;
mod mfa;
pub(crate) mod oauth;
pub(crate) mod oidc;
pub(crate) mod oidc_providers;
pub(crate) mod passkeys;
pub(crate) mod phone;
mod reauth;
mod reset;
pub(crate) mod roles;
mod scim;
pub(crate) mod scim_admin;
mod scim_groups;
pub(crate) mod service_accounts;
pub(crate) mod session;
pub(crate) mod sessions;
mod support;
mod support_requests;
pub(crate) mod users;
mod view_as;

use std::sync::Arc;

use crate::api_key::ApiKeyService;
use crate::mfa::MfaService;
use crate::reset::PasswordResets;
use crate::role::RoleService;
use crate::session::SessionService;
use crate::user::UserService;
use crate::verify::EmailVerifications;

/// Các service mà handler dùng.
#[derive(Clone)]
pub(crate) struct HttpState {
    /// Máy chủ uỷ quyền OAuth cho client MCP; `None`: tắt.
    pub oauth: Option<Arc<crate::oauth::OAuthService>>,
    /// Đăng nhập qua nhà cung cấp danh tính.
    pub oidc: Arc<crate::oidc::OidcService>,
    /// Đồng bộ nhân viên qua SCIM 2.0.
    pub scim: Arc<crate::scim::ScimService>,
    pub sessions: Arc<SessionService>,
    pub users: Arc<UserService>,
    pub roles: Arc<RoleService>,
    pub api_keys: Arc<ApiKeyService>,
    pub mfa: Arc<MfaService>,
    pub resets: Arc<PasswordResets>,
    pub verifications: Arc<EmailVerifications>,
    pub passkeys: Arc<crate::passkey::PasskeyService>,
    /// Số điện thoại đã xác minh của tài khoản.
    pub phones: Arc<crate::phone::PhoneService>,
    pub identities: Arc<crate::identity_verification::IdentityVerificationService>,
    /// Cây tổ chức: cài đặt của khách (`auth.end_user_registration`…). `None`: app không có
    /// module `organizations`.
    pub orgs: Option<Arc<dyn autoxide_organizations::api::OrgDirectory>>,
    /// Quyền vào hỗ trợ của nhân sự nền tảng.
    pub support: Arc<crate::support::SupportService>,
    pub view_as: Arc<crate::view_as::ViewAsService>,
    /// Lời mời người dùng qua email.
    pub invitations: Arc<crate::invitation::Invitations>,
    /// Đăng nhập bằng link qua email.
    pub login_links: Arc<crate::login_link::LoginLinks>,
    /// Uỷ quyền theo cây khách hàng.
    pub delegations: Arc<crate::delegation::DelegationService>,
    /// Rào quyền tối đa cho khách con.
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
    /// Xác nhận lại danh tính (`POST /me/reauth`).
    pub reauth: Arc<crate::reauth::Reauthentication>,
    /// Dữ liệu cá nhân của mọi module, cho `GET /me/export`.
    pub personal_data: autoxide_kernel::unstable::privacy::PersonalDataExport,
    /// Cho người lạ tự đăng ký (`POST /registrations`).
    pub self_registration: bool,
    /// Chống spam của form công khai (`AUTOXIDE_AUTH_ANTISPAM`), cho `POST /registrations`.
    pub forms: crate::antispam::PublicForms,
    /// Header mang quốc gia của người gọi do proxy tin cậy đặt (`AUTOXIDE_AUTH_COUNTRY_HEADER`); `None`: phiên không có quốc gia.
    pub country_header: Option<String>,
}

impl HttpState {
    /// Service của tài khoản dịch vụ, mượn service người dùng và role.
    pub(crate) fn service_accounts(&self) -> crate::service_account::ServiceAccounts<'_> {
        crate::service_account::ServiceAccounts { users: &self.users, roles: &self.roles }
    }
}

/// Mọi endpoint của module (`#[endpoint]` của kernel), hai nhóm.
///
/// Nhóm trả secret chỉ một lần (token phiên, API key mới, secret TOTP, mã khôi phục, token SCIM, đường dẫn đăng nhập,
/// token "xem như", lời mời…) và nhóm mà một response có thể chứa thứ đó: không ai được lưu lại — proxy, trình duyệt,
/// lớp idempotency (RFC 6749 §5.1) — nên mọi response, kể cả lỗi, mang `Cache-Control: no-store`; gửi lại cùng
/// `Idempotency-Key` sau khi đã xong thì 409 `idempotency_result_not_kept`. Nhóm còn lại (role, membership, người dùng,
/// guardrail, phiên, hỗ trợ, SCIM provisioning, uỷ quyền, người dùng cuối) không trả secret: lớp idempotency giữ kết
/// quả, gửi lại nhận đúng câu trả lời cũ. Thêm file route mới: không chắc thì cho vào nhóm `no_store`.
pub(crate) fn endpoints(state: HttpState) -> autoxide_kernel::http::Routes {
    let state = Arc::new(state);
    let secret = secret_routes().with_state(state.clone()).no_store();
    let plain = plain_routes().with_state(state);
    secret.merge(plain)
}

/// Nhóm trả (hay có thể trả) secret: mọi response mang `no-store` (xem [`endpoints`]).
fn secret_routes() -> autoxide_kernel::http::Routes<Arc<HttpState>> {
    session::routes()
        .merge(account::routes())
        .merge(service_accounts::routes())
        .merge(api_keys::routes())
        .merge(api_key_rotation::routes())
        .merge(activations::routes())
        .merge(mfa::routes())
        .merge(reset::routes())
        .merge(email::routes())
        .merge(passkeys::routes())
        .merge(passkeys::login_routes())
        // Số điện thoại (dữ liệu cá nhân) và hạn của mã một lần: lớp idempotency không giữ lại.
        .merge(phone::routes())
        .merge(identity_verification::routes())
        .merge(reauth::routes())
        .merge(login_link::routes())
        .merge(oidc::routes())
        .merge(oidc_providers::routes())
        .merge(invitations::routes())
        .merge(view_as::routes())
        .merge(scim_admin::routes())
        .merge(oauth::routes())
}

/// Nhóm không trả secret: lớp idempotency lưu response (xem [`endpoints`]). Test `plain_routes_return_no_secret` duyệt
/// OpenAPI của nhóm này: thêm trường tên kiểu bí mật vào response 2xx của nó thì test đỏ.
fn plain_routes() -> autoxide_kernel::http::Routes<Arc<HttpState>> {
    roles::routes()
        .merge(memberships::routes())
        .merge(users::routes())
        .merge(guardrails::routes())
        .merge(sessions::routes())
        .merge(end_users::routes())
        .merge(delegations::routes())
        .merge(support::routes())
        .merge(support_requests::routes())
        .merge(scim::routes())
        .merge(scim_groups::routes())
}

/// Việc chỉ làm được trong phiên đăng nhập bằng mật khẩu, không bằng API key (vd đổi
/// cài đặt bảo mật của chính tài khoản): key bị lộ không được dùng để chiếm tài khoản.
fn require_session(
    principal: &autoxide_kernel::access::Principal,
) -> Result<(), autoxide_kernel::error::Error> {
    crate::access::require_session(principal)
}

/// Header `User-Agent` của request, để người dùng nhận ra thiết bị trong danh sách phiên.
pub(super) fn user_agent_of(headers: &autoxide_kernel::http::Headers) -> Option<&str> {
    headers.get("user-agent")
}

/// Ghi quốc gia gần đúng của phiên vừa mở, lấy từ header của proxy tin cậy. Chỉ nhận mã
/// hai chữ ISO 3166-1 (`XX`, `T1` — "không biết", "Tor" của Cloudflare — bị bỏ). Chỉ là thông tin
/// để người dùng nhận ra phiên: ghi lỗi thì ghi log rồi bỏ qua, không làm hỏng lần đăng nhập.
pub(super) async fn note_country_of(
    state: &HttpState,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    headers: &autoxide_kernel::http::Headers,
    session_id: uuid::Uuid,
) {
    let Some(name) = &state.country_header else {
        return;
    };
    record_country(state, tenant, headers.get(name.as_str()), session_id).await;
}

async fn record_country(
    state: &HttpState,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    raw: Option<&str>,
    session_id: uuid::Uuid,
) {
    let Some(country) = raw
        .map(|value| value.trim().to_ascii_uppercase())
        .filter(|code| code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase()))
        .filter(|code| code != "XX")
    else {
        return;
    };
    if let Err(error) = state.sessions.note_country(tenant, session_id, &country).await {
        tracing::warn!(%session_id, %error, "could not record the country of a session");
    }
}

#[cfg(test)]
mod idempotency_tests;
#[cfg(test)]
mod plain_routes_tests;

#[cfg(test)]
mod tests {
    use autoxide_kernel::access::Principal;
    use uuid::Uuid;

    #[test]
    fn api_key_khong_doi_duoc_cai_dat_bao_mat() {
        let session = Principal::new(Uuid::now_v7(), []);
        let key = session.clone().via_api_key(Uuid::now_v7());

        assert!(super::require_session(&session).is_ok());
        assert_eq!(super::require_session(&key).unwrap_err().code(), "auth.session_required");
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! App đầy đủ (module `auth` thật qua mọi lớp chung của kernel, dựng bằng `TestApp`) và
    //! cách gọi nó trong test.

    use autoxide_kernel::access::Permission;
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::mail::Mailer;
    use autoxide_kernel::module::{Manifest, Module};
    use autoxide_testkit::http::{Method, StatusCode};
    use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
    use serde_json::Value;

    use crate::testing::Services;
    use crate::user::NewUser;

    pub const PASSWORD: &str = "correct horse battery staple";

    /// Module `notes` giả: chỉ khai `notes.write`, để role gán được permission của module khác
    /// (như danh mục permission của `crate::testing::services`).
    struct NotesPermissions;

    impl Module for NotesPermissions {
        fn manifest(&self) -> Manifest {
            Manifest::new("notes", "").permissions([
                Permission::new("notes.read", "Read notes."),
                Permission::new("notes.write", "Write notes."),
            ])
        }
    }

    /// App với một người dùng sẵn có, `ada@example.com`; tự đăng ký tắt.
    pub async fn app(test: &TestDatabase) -> (TestApp, Services) {
        app_with(test, false).await
    }

    /// Như [`app`], chọn bật hay tắt tự đăng ký.
    ///
    /// `Services` là service của module dựng riêng trên cùng database, cùng khoá ký token và
    /// cùng cấu hình với module trong app, và dùng chung bên gửi mail giả: thứ một bên ghi,
    /// bên kia đọc được.
    pub async fn app_with(test: &TestDatabase, self_registration: bool) -> (TestApp, Services) {
        app_built(test, self_registration, |builder| builder).await
    }

    /// Như [`app_with`], `extra` thêm vào bộ dựng (vd công bố trait mà module khác thường cung cấp).
    pub async fn app_built(
        test: &TestDatabase,
        self_registration: bool,
        extra: impl FnOnce(TestAppBuilder<'_>) -> TestAppBuilder<'_>,
    ) -> (TestApp, Services) {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let mailer: std::sync::Arc<dyn Mailer> = services.mails.clone();
        let builder = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .setting("AUTOXIDE_AUTH_SELF_REGISTRATION", &self_registration.to_string())
            .setting("AUTOXIDE_AUTH_PASSKEY_RP_ID", crate::testing::PASSKEY_RP_ID)
            .setting("AUTOXIDE_AUTH_PASSKEY_ORIGINS", crate::testing::PASSKEY_ORIGIN)
            .setting("AUTOXIDE_AUTH_COUNTRY_HEADER", "CF-IPCountry")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .module(NotesPermissions);
        let app = extra(builder).build().await.unwrap();
        services
            .users
            .create(
                &tenant,
                Actor::system(),
                NewUser {
                    email: "ada@example.com".to_owned(),
                    name: "Ada".to_owned(),
                    password: Some(PASSWORD.to_owned()),
                },
            )
            .await
            .unwrap();
        (app, services)
    }

    /// Header của một câu trả lời, đọc theo tên không phân biệt hoa thường (`headers["etag"]`); `""` khi thiếu.
    #[derive(Debug, Default)]
    pub struct Headers(Vec<(String, String)>);

    impl std::ops::Index<&str> for Headers {
        type Output = str;

        fn index(&self, name: &str) -> &str {
            self.0
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map_or("", |(_, value)| value.as_str())
        }
    }

    /// Gọi `method /api/v1/auth{path}`; trả trạng thái, header và thân JSON (`Null`
    /// khi thân rỗng).
    pub async fn call(
        app: &TestApp,
        method: &str,
        path: &str,
        authorization: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Headers, Value) {
        let headers: Vec<_> =
            authorization.map(|value| ("authorization", value)).into_iter().collect();
        call_with(app, method, path, &headers, body).await
    }

    /// Như [`call`], với các header tuỳ ý.
    pub async fn call_with(
        app: &TestApp,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, Headers, Value) {
        let method = Method::from_name(method).unwrap();
        let mut request = app.request(method, &format!("/api/v1/auth{path}"));
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let answer = request.send().await.unwrap();
        let json = if answer.body().is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(answer.body()).unwrap()
        };
        let headers = answer
            .header_pairs()
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        (answer.status_code(), Headers(headers), json)
    }

    /// Đăng nhập `email` và trả header `Authorization` dùng được ngay.
    pub async fn bearer(app: &TestApp, email: &str, password: &str) -> String {
        let body = serde_json::json!({"email": email, "password": password});
        let (status, _, login) = call(app, "POST", "/login", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{login}");
        format!("Bearer {}", login["data"]["access_token"].as_str().unwrap())
    }

    /// Như [`bearer`], đăng nhập ở khách nhà của test (`default`) bằng header chọn khách: app có nhiều khách thì
    /// request đăng nhập không nêu khách bị từ chối (`tenant_required`).
    pub async fn bearer_home(app: &TestApp, email: &str, password: &str) -> String {
        let body = serde_json::json!({"email": email, "password": password});
        let headers = [("autoxide-tenant", "default")];
        let (status, _, login) = call_with(app, "POST", "/login", &headers, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{login}");
        format!("Bearer {}", login["data"]["access_token"].as_str().unwrap())
    }
}

/// Xác nhận chủ tài khoản từ thân request: đúng một trong `current_password` / `reauth_token`;
/// sai thì 422 cho ô `current_password`.
pub(crate) fn confirm<'a>(
    current_password: &'a str,
    reauth_token: Option<&'a str>,
) -> Result<crate::reauth::Confirm<'a>, autoxide_kernel::error::Error> {
    crate::reauth::Confirm::from_request(current_password, reauth_token)
        .map_err(|problem| autoxide_kernel::error::Error::validation(vec![problem]))
}
