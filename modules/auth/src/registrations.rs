//! Phần đăng ký của `Module::start` cần service đã dựng (tách khỏi `lib.rs`): endpoint, tool MCP, job, event nghe, exporter,
//! kiểm tra của `doctor`, bản sao sandbox, hook tách khách, cấu hình cho giao diện.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobRegistration;
use autoxide_kernel::module::StartContext;

use super::*;

impl AuthModule {
    // Phần đăng ký của `start` cần service đã dựng: endpoint, tool MCP, job, kiểm tra của `doctor`, event nghe, bản
    // sao sandbox, hook tách khách, cấu hình cho giao diện.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register(
        &self,
        context: &mut StartContext<'_>,
        config: &AuthConfig,
        state: http::HttpState,
        administrator: Arc<doctor::Administrator>,
        outbox: Outbox,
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
            signups: config.unverified_signup_days.map(|days| cleanup::Signups {
                users: state.users.clone(),
                tenants: administrator.tenants.clone(),
                days,
            }),
        };
        context.job(JobRegistration::new(cleanup::KIND, Arc::new(cleanup)))?;
        context.job(JobRegistration::new(
            expiry_notice::KIND,
            Arc::new(expiry_notice::ExpiryNotices {
                tenants: administrator.tenants.clone(),
                outbox,
            }),
        ))?;
        context.export_handler(
            &member_export::MEMBERS_EXPORT,
            Arc::new(member_export::MembersExport {
                roles: state.roles.clone(),
                orgs: state.orgs.clone(),
            }),
        )?;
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
            support::sweep::SWEEP,
            Arc::new(support::sweep::SupportSweep(state.support.clone())),
        ))?;
        for subscription in support::requests::subscriptions(state.support.clone()) {
            context.subscribe(subscription)?;
        }
        // Event hỗ trợ ghi ở khách nền tảng → bản cho khách được vào.
        for subscription in support::relay::subscriptions(
            state.support.tenants.clone(),
            state.support.outbox.clone(),
        ) {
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
            orgs: state.orgs.clone(),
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
            "Access tokens are signed with a key every server shares: AUTOXIDE_AUTH_TOKEN_SECRET, \
             or a key derived from the server's secret key.",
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
}
