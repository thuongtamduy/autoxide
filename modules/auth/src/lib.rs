//! Module `auth`: tài khoản người dùng và mật khẩu.
//!
//! Đây là module của core, không phải module nghiệp vụ: mọi bản cài Autoxide đều
//! cần nó: người dùng với mật khẩu hash bằng Argon2id, đăng nhập bằng access
//! token và refresh token xoay vòng, role, permission, API key, MFA, passkey, OIDC, SCIM.
//!
//! Module khác KHÔNG đọc bảng `auth_…`; chúng lấy người dùng qua trait
//! [`api::Users`] mà module này công bố lúc khởi động.

mod access;
#[cfg(test)]
mod activation_sweep_tests;
#[cfg(test)]
mod activation_tests;
#[cfg(test)]
mod admin_mfa_tests;
mod antispam;
#[cfg(test)]
mod antispam_tests;
pub mod api;
mod api_key;
#[cfg(test)]
mod api_key_approval_tests;
#[cfg(test)]
mod api_key_scope_tests;
#[cfg(test)]
mod background_principal_tests;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod breached;
#[cfg(test)]
mod breached_tests;
mod cleanup;
mod client_config;
mod config;
#[cfg(test)]
mod credential_key_tests;
mod cross_tenant;
mod delegation;
#[cfg(test)]
mod delegation_tests;
mod doctor;
mod email_report;
mod events;
mod find;
#[cfg(test)]
mod grant_step_up_tests;
mod guardrail;
#[cfg(test)]
mod guardrail_account_tests;
#[cfg(test)]
mod guardrail_tests;
#[cfg(test)]
mod hardening_tests;
mod holders;
#[cfg(test)]
mod holders_tests;
mod http;
mod invitation;
mod links;
#[cfg(test)]
mod list_pages_tests;
#[cfg(test)]
mod list_plan_tests;
mod login_link;
#[cfg(test)]
mod login_policy_tests;
#[cfg(test)]
mod me_statements_tests;
#[cfg(test)]
mod member_seat_tests;
mod mfa;
mod migration;
mod oauth;
mod oidc;
#[cfg(test)]
mod org_tests;
mod passkey;
mod password;
#[cfg(test)]
mod password_change_tests;
#[cfg(test)]
mod password_race_tests;
#[cfg(test)]
mod pending_paths_tests;
mod pending_registration;
mod permissions;
#[cfg(test)]
mod personal_fields_tests;
mod policy;
mod privacy;
#[cfg(test)]
mod read_only_status_tests;
#[cfg(test)]
mod read_only_tests;
mod reauth;
mod recovery;
#[cfg(test)]
pub(crate) mod registration_tests;
mod relocation;
mod reset;
mod resource;
#[cfg(test)]
mod revocation_reads_tests;
mod role;
mod sandbox;
mod scim;
mod security_mail;
#[cfg(test)]
mod security_mail_tests;
#[cfg(test)]
mod self_change_tests;
#[cfg(test)]
mod self_grant_race_tests;
#[cfg(test)]
mod self_service_tests;
mod service_account;
mod session;
#[cfg(test)]
mod session_lifetime_tests;
mod settings;
mod step_up;
#[cfg(test)]
mod step_up_tests;
mod support;
#[cfg(test)]
mod support_request_tests;
#[cfg(test)]
mod support_tests;
#[cfg(test)]
mod tenancy_tests;
mod token;
mod tools;
mod user;
mod verify;
mod view_as;
#[cfg(test)]
mod view_as_tests;
#[cfg(test)]
mod web_tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::JobRegistration;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::mail::Mailer;

use crate::access::RequestAuthenticator;
use crate::api_key::ApiKeyService;
use crate::config::AuthConfig;
use crate::mfa::MfaService;
use crate::password::Passwords;
use crate::role::RoleService;
use crate::session::{LoginThrottle, SessionService};
use crate::token::AccessTokens;
use crate::user::UserService;

/// Module `auth`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    AuthModule::default()
}

#[derive(Default)]
struct AuthModule {
    /// Có sau `configure`.
    config: Option<AuthConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (endpoint, tool MCP, job, event nghe, kiểm tra của `doctor`, hook tách khách, trait cho module khác).
impl Module for AuthModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "auth",
            "User accounts, sign-in with passwords, passkeys and TOTP, access and refresh tokens, \
             API keys, roles and permissions.",
        )
        // Core không chạy được nếu thiếu module này: `AUTOXIDE_MODULES` không tắt được nó.
        .essential()
        // Trạng thái nghi thức passkey (challenge đang chờ): không vào bản xuất dữ liệu khách.
        .secret_columns([("auth_passkey_ceremony", "state")])
        // Module nền: không gói nào tắt được.
        .always_enabled()
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được bật kèm (bước
        // 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["mail"])
        // Module dùng "nếu có" (`Manifest::optional`) khởi động sau module này, đăng ký theo thứ tự nào cũng vậy.
        .provides::<dyn autoxide_kernel::unstable::access::PermissionHolders>()
        .features([api_key::API_KEYS_FEATURE, scim::SCIM_FEATURE])
        .limits([crate::role::MEMBERS_LIMIT])
        .migrations(migration::all)
        .records(records())
        .org_settings(settings::all())
        .tenant_settings(tenant_settings())
        .retention(self.retention())
        .permissions(permissions::all())
        // Mọi lý do chạm khách khác khách được trao: một chỗ, xem `cross_tenant.rs`.
        .cross_tenant(cross_tenant::all())
        .events(events::all())
        .schedules([
            cleanup::schedule(),
            role::activation::sweep_schedule(),
            support::requests::sweep_schedule(),
        ])
        .body_limits(http::oauth::body_limits())
        .translation("vi", include_str!("../locales/vi.json"))
        .navigation(navigation())
        // Tách / gộp khách: chính sách ở `relocation.rs`; hook chép rào quyền đóng góp trong `start`.
        .relocation(relocation::relocation())
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(AuthConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn autoxide_kernel::unstable::find::FinderSource>(Arc::new(
            find::Users,
        ))?;
        // Khách mới có role `admin` (mọi permission) như khách mặc định.
        context.contribute::<dyn autoxide_kernel::tenancy::TenantSeed>(Arc::new(
            role::AdminRoleSeed,
        ))?;
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `auth` started before it was configured"))?;
        // Service không giữ database: mỗi hàm nhận khách của request.
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let tenants: autoxide_kernel::unstable::tenancy::TenantDirectory = context.kernel()?;
        let outbox: autoxide_kernel::event::Outbox = context.kernel()?;
        let jobs: autoxide_kernel::job::JobQueue = context.kernel()?;
        let entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle =
            context.kernel()?;
        let administrator = Arc::new(doctor::Administrator { tenants: tenants.clone() });
        // Chính sách đăng nhập theo khách: đọc cài đặt ở nút gốc qua `organizations`.
        let policy = policy::TenantPolicy::new(
            context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
        );
        // `auth.require_mfa`: cài đặt khách của kernel (có cache), đọc ở mọi lần dựng quyền.
        let mfa_policy = mfa::MfaPolicy::new(
            context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok(),
        );
        let users = Arc::new(
            UserService::new(Passwords::new().with_policy(policy.clone()), outbox.clone())
                .with_mfa_policy(mfa_policy.clone()),
        );
        let secret = match config.token_secret.clone() {
            Some(secret) => secret,
            None => {
                tracing::warn!(
                    "AUTOXIDE_AUTH_TOKEN_SECRET is not set, so a random signing key is used for this \
                     run: every access token stops working when the server restarts (people and \
                     scripts must sign in or refresh again), and several servers cannot accept each \
                     other's tokens. Fix: put `AUTOXIDE_AUTH_TOKEN_SECRET=<output of `openssl rand \
                     -base64 48`>` in .env or the environment, then restart."
                );
                random_secret()?
            }
        };
        let access_tokens = AccessTokens::new(secret, config.access_token_ttl)
            .with_previous(config.token_secret_previous.clone());
        let throttle = LoginThrottle::new(config.login_max_failures, config.login_lock)?;
        let mailer = context.require::<dyn Mailer>()?;
        let secrets = context.require::<autoxide_kernel::secret::SecretKey>()?;

        let mfa = Arc::new(
            MfaService::new(secrets.as_ref().clone(), config.totp_issuer.clone(), outbox.clone())
                .with_policy(policy.clone()),
        );
        let sessions = Arc::new(
            SessionService::new(
                users.clone(),
                access_tokens,
                config.refresh_token_ttl,
                throttle,
                mfa.clone(),
                outbox.clone(),
                tenants.clone(),
            )?
            .with_session_max(config.session_max)
            .with_policy(policy),
        );
        // Link trong thư theo khách: `kernel.public_url` và trang riêng `auth.link.*` (kernel kiểm host); cũng đọc
        // RP ID passkey theo khách (`auth.passkey_rp_id`, tên miền đã xác minh của khách).
        let links = context
            .require::<autoxide_kernel::unstable::tenancy::SiteLinks>()
            .map(|links| (*links).clone())
            .unwrap_or_default();
        let passkeys = Arc::new(
            passkey::PasskeyService::new(
                users.clone(),
                sessions.clone(),
                outbox.clone(),
                config.passkey.as_ref(),
            )?
            .with_links(links.clone()),
        );
        let verifications = Arc::new(verify::EmailVerifications {
            users: users.clone(),
            sessions: sessions.clone(),
            mailer: mailer.clone(),
            translations: context.translations().clone(),
            outbox: outbox.clone(),
            jobs: jobs.clone(),
            links: links.clone(),
            url: config.email_verification_url.clone(),
            report_url: config.email_change_report_url.clone(),
            tenants: tenants.clone(),
        });
        let roles = Arc::new(
            RoleService::new(context.permissions().clone(), outbox.clone())
                .with_translations(context.translations().clone())
                .with_entitlements(entitlements.clone())
                .with_mfa_policy(mfa_policy.clone()),
        );
        context.usage_counter(&crate::role::MEMBERS_LIMIT, Arc::new(crate::role::MemberCounter))?;
        let mut api_keys = ApiKeyService::new(
            roles.clone(),
            sessions.clone(),
            outbox.clone(),
            mfa.clone(),
            passkeys.clone(),
        )
        .with_max_days(config.api_key_max_days);
        // Cấu hình theo khách do kernel công bố; thiếu (chương trình rút gọn) thì không duyệt key.
        if let Ok(settings) = context.require::<dyn autoxide_kernel::tenancy::TenantSettings>() {
            api_keys = api_keys.with_settings(settings);
        }
        // Chia sẻ bản ghi của kernel: key "chỉ bản ghi đã chọn".
        if let Ok(shares) = context.require::<autoxide_kernel::unstable::access::Shares>() {
            api_keys = api_keys.with_shares(shares);
        }
        let api_keys = Arc::new(api_keys);
        // Chống spam của form công khai (`AUTOXIDE_AUTH_ANTISPAM`): `SpamGuard` do module nội bộ `antispam` của
        // kernel công bố (luôn đăng ký trước mọi module).
        let forms = antispam::PublicForms::new(
            if config.antispam {
                Some(context.require::<autoxide_kernel::unstable::antispam::SpamGuard>()?)
            } else {
                None
            },
            config.antispam_per_address,
            config.antispam_per_email,
        )?;
        let resets = Arc::new(reset::PasswordResets {
            jobs: jobs.clone(),
            users: users.clone(),
            mailer: mailer.clone(),
            translations: context.translations().clone(),
            outbox: outbox.clone(),
            links: links.clone(),
            url: config.password_reset_url.clone(),
            tenants: tenants.clone(),
            forms: forms.clone(),
        });
        let delegations = Arc::new(delegation::DelegationService {
            tenants: tenants.clone(),
            outbox: outbox.clone(),
            catalog: context.permissions().clone(),
            mfa_policy: mfa_policy.clone(),
        });
        let support = Arc::new(support::SupportService {
            tenants: tenants.clone(),
            outbox: outbox.clone(),
            max_hours: config.support_max_hours,
            catalog: context.permissions().clone(),
            jobs: jobs.clone(),
            mfa_policy: mfa_policy.clone(),
        });
        let guardrails = Arc::new(guardrail::GuardrailService::new(
            tenants.clone(),
            context.kernel::<autoxide_kernel::db::ControlPlane>()?,
            context.permissions().clone(),
            outbox.clone(),
        ));
        // Máy chủ uỷ quyền OAuth cho client MCP: bật khi có public URL và trang
        // consent; kernel phục vụ tài liệu khám phá từ metadata nó công bố.
        let public_url = context
            .require::<autoxide_kernel::unstable::public_url::PublicUrl>()
            .ok()
            .and_then(|url| url.base().ok().map(str::to_owned));
        let oauth_config = config.oauth_consent_url.clone().map(|consent_url| oauth::OAuthConfig {
            consent_url,
            dynamic_registration: config.oauth_dynamic_registration,
            allow_private_networks: config.oauth_allow_private_networks,
            grant_days: config.oauth_grant_days,
            access_ttl: autoxide_kernel::time::Duration::from_std(config.access_token_ttl),
        });
        let oauth = oauth::OAuthService::enabled(
            oauth_config,
            public_url.as_deref(),
            tenants.clone(),
            roles.clone(),
            guardrails.clone(),
            context.permissions().clone(),
            outbox.clone(),
        )?
        .map(Arc::new);
        let oauth_issuer = oauth.as_ref().map(|oauth| oauth.issuer.clone());
        if let Some(oauth) = &oauth {
            context.provide::<dyn autoxide_kernel::unstable::access::AuthorizationServer>(
                Arc::new(oauth::Metadata(oauth.clone())),
            )?;
        }
        // Xem như người dùng, chỉ đọc.
        let view_as = Arc::new(view_as::ViewAsService {
            roles: roles.clone(),
            sessions: sessions.clone(),
            support: support.clone(),
            guardrails: guardrails.clone(),
            outbox: outbox.clone(),
        });
        let authenticator = RequestAuthenticator {
            view_as: view_as.clone(),
            oauth: oauth.clone(),
            guardrails: guardrails.clone(),
            support: support.clone(),
            sessions: sessions.clone(),
            roles: roles.clone(),
            api_keys: api_keys.clone(),
            tenants: tenants.clone(),
            delegations: delegations.clone(),
            step_up: step_up::StepUpPolicy {
                window: autoxide_kernel::time::Duration::from_mins(config.step_up_minutes),
                settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok(),
            },
        };
        // `Arc<X>` tự đổi thành `Arc<dyn Trait>`: bên dùng chỉ thấy trait.
        context.provide::<dyn Authenticator>(Arc::new(authenticator))?;
        context.provide::<dyn api::Users>(users.clone())?;
        // Mail của sandbox chỉ tới nhân viên khách gốc vào được sandbox.
        context.provide::<dyn autoxide_kernel::unstable::tenancy::sandbox::SandboxRecipients>(
            Arc::new(sandbox::StaffRecipients { tenants: tenants.clone() }),
        )?;
        context.provide::<dyn api::TenantAdmins>(users.clone())?;
        // Ai giữ một permission ở một nút, cho module gửi thông báo / giao việc theo quyền mà không phụ thuộc module này.
        context.provide::<dyn autoxide_kernel::unstable::access::PermissionHolders>(Arc::new(
            holders::Holders { roles: roles.clone(), guardrails: guardrails.clone() },
        ))?;
        // Tên hiển thị của người dùng cho module khác (vd tên người làm trong audit log).
        context.resource_type(resource::USER, Arc::new(resource::UserResolver))?;
        // Tên tài khoản và role cạnh id trong yêu cầu chờ duyệt, cho người được xem chúng.
        context.record_labels(user::labels::USER_FIELDS, Arc::new(user::labels::UserLabels))?;
        context.record_labels(role::labels::ROLE_FIELDS, Arc::new(role::labels::RoleLabels))?;
        context.provide::<dyn api::Accounts>(users.clone())?;
        context.provide::<dyn api::AccountRecovery>(Arc::new(recovery::OperatorRecovery {
            users: users.clone(),
            mfa: mfa.clone(),
            passkeys: passkeys.clone(),
        }))?;
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            privacy::AuthPersonalData {
                users: users.clone(),
                roles: roles.clone(),
                sessions: sessions.clone(),
                api_keys: api_keys.clone(),
                passkeys: passkeys.clone(),
                mfa: mfa.clone(),
            },
        ))?;
        let reauth = Arc::new(reauth::Reauthentication {
            sessions: sessions.clone(),
            mfa: mfa.clone(),
            passkeys: passkeys.clone(),
            mailer: mailer.clone(),
            translations: context.translations().clone(),
            ttl: autoxide_kernel::time::Duration::from_std(config.reauth_ttl),
        });
        let login_links = Arc::new(login_link::LoginLinks {
            enabled: config.login_link,
            jobs: jobs.clone(),
            users: users.clone(),
            sessions: sessions.clone(),
            mailer: mailer.clone(),
            translations: context.translations().clone(),
            outbox: outbox.clone(),
            links: links.clone(),
            url: config.login_link_url.clone(),
            minutes: config.login_link_minutes,
            tenants: tenants.clone(),
            forms: forms.clone(),
            entitlements: entitlements.clone(),
        });
        let oidc = Arc::new(oidc::OidcService {
            enabled: config.oidc,
            providers: oidc::ProviderService {
                secrets: secrets.as_ref().clone(),
                outbox: outbox.clone(),
                catalog: context.permissions().clone(),
            },
            client: oidc::OidcClient::new(config.oidc_allow_private_networks)?,
            users: users.clone(),
            roles: roles.clone(),
            guardrails: guardrails.clone(),
            sessions: sessions.clone(),
            outbox: outbox.clone(),
            secrets: secrets.as_ref().clone(),
            tenants: tenants.clone(),
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            entitlements: entitlements.clone(),
            self_registration: config.self_registration,
        });
        let invitations = Arc::new(invitation::Invitations {
            users: users.clone(),
            roles: roles.clone(),
            guardrails: guardrails.clone(),
            sessions: sessions.clone(),
            jobs: jobs.clone(),
            mailer: mailer.clone(),
            translations: context.translations().clone(),
            outbox: outbox.clone(),
            tenants: tenants.clone(),
            links: links.clone(),
            url: config.invitation_url.clone(),
            days: config.invitation_days,
            entitlements: entitlements.clone(),
            forms: forms.clone(),
        });
        context.provide::<dyn api::Invitations>(invitations.clone())?;
        // Đồng bộ nhân viên qua SCIM: khách lấy từ token SCIM qua sổ database.
        let scim = Arc::new(scim::ScimService {
            tenants: tenants.clone(),
            outbox: outbox.clone(),
            entitlements: entitlements.clone(),
            users: users.clone(),
            roles: roles.clone(),
            guardrails: guardrails.clone(),
        });
        // Nhóm SCIM chưa có luật ánh xạ vào hộp việc.
        context.contribute::<dyn autoxide_kernel::unstable::work::WorkSource>(Arc::new(
            scim::UnmappedGroups,
        ))?;
        let state = http::HttpState {
            view_as,
            oauth,
            scim,
            oidc,
            support,
            invitations: invitations.clone(),
            login_links: login_links.clone(),
            delegations,
            guardrails,
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            reauth,
            personal_data: context.kernel()?,
            sessions,
            users,
            roles,
            api_keys,
            mfa,
            resets: resets.clone(),
            verifications: verifications.clone(),
            passkeys,
            self_registration: config.self_registration,
            forms,
            country_header: config.country_header.clone(),
        };
        self.register(
            context,
            &config,
            state,
            administrator,
            oauth_issuer,
            login_links,
            invitations,
            resets,
            verifications,
        )
    }
}

impl AuthModule {
    // Phần đăng ký của `start` cần service đã dựng: endpoint, tool MCP, job, kiểm tra của `doctor`, event nghe, bản
    // sao sandbox, hook tách khách, cấu hình cho giao diện.
    #[allow(clippy::too_many_arguments)]
    fn register(
        &self,
        context: &mut StartContext<'_>,
        config: &AuthConfig,
        state: http::HttpState,
        administrator: Arc<doctor::Administrator>,
        oauth_issuer: Option<String>,
        login_links: Arc<login_link::LoginLinks>,
        invitations: Arc<invitation::Invitations>,
        resets: Arc<reset::PasswordResets>,
        verifications: Arc<verify::EmailVerifications>,
    ) -> Result<(), Error> {
        let state = Arc::new(state);
        context.tools(tools::all(&state))?;
        // Endpoint của module (`#[endpoint]`), dưới `/api/v1/auth`. Clone trạng thái chỉ là clone vài `Arc`.
        context.routes(http::endpoints((*state).clone()))?;
        let cleanup = cleanup::Cleanup {
            spam: context.require::<autoxide_kernel::unstable::antispam::SpamGuard>().ok(),
            signups: config.unverified_signup_days.map(|days| cleanup::Signups {
                users: state.users.clone(),
                tenants: administrator.tenants.clone(),
                days,
            }),
        };
        context.job(JobRegistration::new(cleanup::KIND, Arc::new(cleanup)))?;
        // Nâng quyền đúng lúc: ghi `expired` cho lần kích hoạt hết hạn; nghe kết quả duyệt.
        context.job(JobRegistration::new(
            role::activation::SWEEP,
            Arc::new(role::activation::ActivationSweep {
                roles: state.roles.clone(),
                tenants: administrator.tenants.clone(),
            }),
        ))?;
        for subscription in
            role::activation::subscriptions(state.roles.clone(), state.guardrails.clone())
        {
            context.subscribe(subscription)?;
        }
        // Khách duyệt từng lần khi nhân sự nền tảng xin vào.
        context.job(JobRegistration::new(
            support::requests::OPEN_APPROVAL,
            Arc::new(support::requests::ApprovalOpener(state.support.clone())),
        ))?;
        context.job(JobRegistration::new(
            support::requests::SWEEP,
            Arc::new(support::requests::SupportSweep(state.support.clone())),
        ))?;
        for subscription in support::requests::subscriptions(state.support.clone()) {
            context.subscribe(subscription)?;
        }
        context
            .job(JobRegistration::new(reset::SEND_RESET, Arc::new(reset::ResetMailer(resets))))?;
        context.job(JobRegistration::new(
            invitation::SEND_INVITATION,
            Arc::new(invitation::InvitationMailer(invitations)),
        ))?;
        context.job(JobRegistration::new(
            login_link::SEND_LOGIN_LINK,
            Arc::new(login_link::LoginLinkMailer(login_links)),
        ))?;
        // Thư cảnh báo bảo mật tới chủ tài khoản: nghe event của chính `auth`, gửi sau commit.
        let alerts = security_mail::SecurityMail {
            users: verifications.users.clone(),
            mailer: verifications.mailer.clone(),
            translations: verifications.translations.clone(),
        };
        for subscription in security_mail::subscriptions(alerts) {
            context.subscribe(subscription)?;
        }
        context.job(JobRegistration::new(
            email_report::SEND_EMAIL_CHANGED,
            Arc::new(email_report::EmailChangedMailer(verifications)),
        ))?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "administrator",
            "An active account with the `admin` role exists, so someone can manage the server.",
            administrator.clone(),
        ))?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "token_secret",
            "AUTOXIDE_AUTH_TOKEN_SECRET is set, so access tokens survive a restart and work \
             on every server.",
            Arc::new(doctor::TokenSecret { configured: config.token_secret.is_some() }),
        ))?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "mcp_oauth",
            "MCP clients (Claude, ChatGPT, IDEs) can sign in with OAuth instead of an API key.",
            Arc::new(doctor::McpOAuth { issuer: oauth_issuer }),
        ))?;
        // Lệnh sinh dữ liệu đo: chỉ có khi bật cargo feature `bench-seed`.
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(administrator.tenants.clone()))?;
        // Uỷ quyền vào sandbox: nghe event sandbox của kernel; rào quyền theo khách bị xoá.
        for subscription in sandbox::subscriptions() {
            context.subscribe(subscription)?;
        }
        for subscription in guardrail::subscriptions(Some(state.guardrails.clone())) {
            context.subscribe(subscription)?;
        }
        // Sao role vào sandbox mới.
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::sandbox::SandboxCopy>(
            Arc::new(sandbox::RoleCopy { roles: state.roles.clone() }),
        )?;
        // Rào quyền chép sang khách mới ngay trong bước mở nó.
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::SwitchHook>(Arc::new(
            guardrail::GuardrailSwitch(state.guardrails.clone()),
        ))?;
        // Passkey và tự đăng ký là cấu hình theo khách: request xác định được khách thì lấy của khách.
        if let Some(section) = client_config::section(config)? {
            context.client_config(section.per_tenant(Arc::new(client_config::TenantSignIn {
                passkeys: state.passkeys.clone(),
                orgs: state.orgs.clone(),
                self_registration: state.self_registration,
            })))?;
        }
        Ok(())
    }

    // Thời hạn lưu dữ liệu cá nhân, đọc từ cấu hình đang có.
    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let Some(config) = &self.config else {
            return Vec::new();
        };
        let days = u32::try_from(config.refresh_token_ttl.as_secs() / 86_400).unwrap_or(u32::MAX);
        vec![
            RetentionPolicy::new(
                "auth.accounts",
                "Accounts (email, name, password hash); kept until the account is deleted.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            ),
            RetentionPolicy::new(
                "auth.sessions",
                "Sign-in sessions and refresh tokens (hashed).",
                DataCategory::Security,
                Keep::Days(days.max(1)),
            )
            .setting(config::REFRESH_TOKEN_DAYS.name),
        ]
    }
}

// Menu của giao diện quản trị.
fn navigation() -> autoxide_kernel::unstable::module::navigation::Navigation {
    use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
    Navigation::default()
        .group(NavGroup::new("organization", "Organization", "sitemap", 90))
        .group(NavGroup::new("end_users", "End users", "users", 60))
        .group(NavGroup::new("settings", "Settings", "gear", 110))
        .item(
            NavItem::new("organization.access", "organization", "People and roles", 20)
                .permissions(&[crate::permissions::USERS_READ, crate::permissions::ROLES_READ]),
        )
        .item(
            NavItem::new("end_users.accounts", "end_users", "End-user accounts", 10)
                .permissions(&[crate::permissions::END_USERS_READ]),
        )
        .item(
            NavItem::new("settings.api_keys", "settings", "API keys", 20)
                .mobile(autoxide_kernel::unstable::module::navigation::MobilePlacement::Hidden, 20),
        )
}

// Mọi bản ghi (`#[derive(Record)]`) của module, cho bước đối chiếu lúc khởi động.
fn records() -> Vec<autoxide_kernel::db::RecordInfo> {
    vec![
        autoxide_kernel::db::RecordInfo::of::<api_key::entity::KeyRow>(),
        autoxide_kernel::db::RecordInfo::of::<api_key::entity::KeyPermissionRow>(),
        autoxide_kernel::db::RecordInfo::of::<user::entity::UserRow>(),
        autoxide_kernel::db::RecordInfo::of::<pending_registration::PendingRegistrationRow>(),
        autoxide_kernel::db::RecordInfo::of::<mfa::entity::TotpRow>(),
        autoxide_kernel::db::RecordInfo::of::<mfa::entity::RecoveryCodeRow>(),
        autoxide_kernel::db::RecordInfo::of::<passkey::entity::PasskeyRow>(),
        autoxide_kernel::db::RecordInfo::of::<passkey::entity::CeremonyRow>(),
        autoxide_kernel::db::RecordInfo::of::<oauth::entity::ClientRow>(),
        autoxide_kernel::db::RecordInfo::of::<oauth::entity::GrantRow>(),
        autoxide_kernel::db::RecordInfo::of::<oauth::entity::TokenRow>(),
        autoxide_kernel::db::RecordInfo::of::<oauth::entity::RevokedTokenRow>(),
        autoxide_kernel::db::RecordInfo::of::<oidc::identity::IdentityRow>(),
        autoxide_kernel::db::RecordInfo::of::<oidc::provider::ProviderRow>(),
        autoxide_kernel::db::RecordInfo::of::<support::SupportGrantRow>(),
        autoxide_kernel::db::RecordInfo::of::<view_as::ViewAsSessionRow>(),
        autoxide_kernel::db::RecordInfo::of::<view_as::ViewAsConsentRow>(),
        autoxide_kernel::db::RecordInfo::of::<support::requests::SupportRequestRow>(),
        autoxide_kernel::db::RecordInfo::of::<support::policy::SupportPolicyRow>(),
        autoxide_kernel::db::RecordInfo::of::<role::service::activation::ActivationRuleRow>(),
        autoxide_kernel::db::RecordInfo::of::<role::service::activation::ActivationRow>(),
        autoxide_kernel::db::RecordInfo::of::<role::service::emergency::EmergencyRow>(),
        autoxide_kernel::db::RecordInfo::of::<delegation::DelegationRow>(),
        autoxide_kernel::db::RecordInfo::of::<invitation::InvitationRow>(),
        autoxide_kernel::db::RecordInfo::of::<guardrail::entity::GuardrailRow>(),
        autoxide_kernel::db::RecordInfo::of::<scim::entity::ScimTokenRow>(),
        autoxide_kernel::db::RecordInfo::of::<scim::entity::ScimUserRow>(),
        autoxide_kernel::db::RecordInfo::of::<scim::entity::ScimGroupRow>(),
        autoxide_kernel::db::RecordInfo::of::<scim::entity::ScimMemberRow>(),
        autoxide_kernel::db::RecordInfo::of::<scim::entity::ScimMappingRow>(),
        autoxide_kernel::db::RecordInfo::of::<scim::entity::ScimGrantRow>(),
        autoxide_kernel::db::RecordInfo::of::<session::entity::RefreshTokenRow>(),
        autoxide_kernel::db::RecordInfo::of::<session::challenge::ChallengeRow>(),
        autoxide_kernel::db::RecordInfo::of::<role::entity::RoleRow>(),
        autoxide_kernel::db::RecordInfo::of::<role::entity::RolePermissionRow>(),
        autoxide_kernel::db::RecordInfo::of::<role::entity::UserRoleRow>(),
    ]
}

fn tenant_settings() -> Vec<autoxide_kernel::tenancy::TenantSetting> {
    let mut settings = vec![
        api_key::REQUIRE_APPROVAL,
        step_up::STEP_UP,
        step_up::STEP_UP_PERMISSIONS,
        mfa::REQUIRE_MFA,
        passkey::TENANT_RP_ID,
    ];
    settings.extend(links::ALL);
    settings
}

/// Khoá ký token ngẫu nhiên 256 bit, khi người cài chưa đặt khoá.
fn random_secret() -> Result<Vec<u8>, Error> {
    let mut secret = vec![0u8; 32];
    getrandom::fill(&mut secret)
        .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
    Ok(secret)
}

#[cfg(test)]
// Đồ dùng chung cho test, ở file riêng dưới `src/tests/` (mã test, gate không đếm như mã chạy thật).
#[path = "tests/testing.rs"]
pub(crate) mod testing;
