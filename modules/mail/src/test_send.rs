//! Gửi thử: quản trị kiểm cả đường gửi thật (hàng đợi → máy chủ SMTP của khách hay của máy chủ → hộp thư người
//! nhận), không chỉ kết nối SMTP (`POST /kernel/settings/{name}/test` chỉ mở kết nối và gửi NOOP).
//!
//! Nội dung cố định (không nhận tiêu đề / thân từ người gọi): endpoint này không thành đường gửi thư tuỳ ý. Đi
//! qua `dyn Mailer` đã bọc của kernel nên khách sandbox không gửi ra ngoài, địa chỉ đang chặn bị bỏ như mọi thư.
//! Giới hạn [`PER_HOUR`] lần mỗi giờ cho mỗi khách.

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal, Risk};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{MailTemplate, Mailer};
use autoxide_kernel::unstable::throttle::{Outcome, Throttle};
use uuid::Uuid;

/// Gửi thư thử: người nhận do người gọi chọn, nên là quyền riêng (không gộp vào quyền xem sổ dội).
pub(crate) const MAIL_TEST: Permission = Permission::new(
    "mail.test",
    "Send a fixed test mail to an address of your choice, to check that this tenant's mail is delivered.",
)
.with_risk(Risk::Write);

/// Số thư thử mỗi giờ cho mỗi khách.
pub(crate) const PER_HOUR: u32 = 10;

const TEST_MAIL: MailTemplate = MailTemplate::new(
    "mail.mail.test",
    "Test mail",
    "This is a test mail, sent at the request of an administrator to check that mail is delivered. \
     If it reached you, mail works. If you did not expect it, you can ignore it.",
);

pub(crate) struct TestMail {
    /// `dyn Mailer` lấy lại từ kernel sau khi module cung cấp: bản đã bọc lớp cách ly sandbox.
    mailer: Arc<dyn Mailer>,
    throttle: Throttle,
    translations: Translations,
}

impl TestMail {
    pub(crate) fn new(mailer: Arc<dyn Mailer>, translations: Translations) -> Result<Self, Error> {
        let throttle = Throttle::new("mail", PER_HOUR, std::time::Duration::from_secs(3600))?;
        Ok(TestMail { mailer, throttle, translations })
    }

    /// Xếp hàng một thư thử tới `to`, bằng ngôn ngữ `language`. Trả lỗi như `Mailer::send` (địa chỉ sai) hay
    /// `mail.test_throttled` khi khách đã gửi đủ [`PER_HOUR`] thư thử trong giờ.
    pub(crate) async fn send(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        to: &str,
        language: Language,
    ) -> Result<(), Error> {
        principal.require(&MAIL_TEST)?;
        // Kiểm địa chỉ trước khi đếm: gõ sai không tốn lượt.
        if crate::bounces::address_of(to).is_none() {
            return Err(Error::validation(vec![FieldError::new(
                "to",
                "email",
                "must be a mail address, like `ada@example.com`",
            )]));
        }
        if let Outcome::Limited { retry_after } = self.throttle.hit(tenant, "test").await? {
            return Err(Error::too_many_requests(
                "mail.test_throttled",
                "Too many test mails; try again in {seconds} seconds.",
            )
            .with_param("seconds", retry_after.to_string())
            .with_retry_after(retry_after));
        }
        let mut mail = TEST_MAIL.mail(to, &self.translations, language, &[]);
        // `Auto-Submitted: auto-generated` có ở mọi thư (`compose.rs`).
        mail = mail
            // Nguồn `mail.test` hiện trên sổ dội khi địa chỉ đang chặn; ID riêng mỗi lần để không bị gộp.
            .dedupe_key(format!("mail.test:{}", Uuid::now_v7()));
        self.mailer.send(tenant, mail).await?;
        tracing::info!(tenant_id = %tenant.id(), user_id = %principal.user_id(), "test mail queued");
        Ok(())
    }
}

pub(crate) mod http {
    //! `POST /api/v1/mail/test`.
    use std::sync::Arc;

    use autoxide_kernel::access::Principal;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::http::{Queued, Routes, Schema, State, ValidJson, Validate, endpoint};
    use autoxide_kernel::i18n::Language;
    use autoxide_kernel::response::Problem;
    use autoxide_kernel::routes;
    use autoxide_kernel::tenancy::TenantContext;
    use serde::Deserialize;

    use super::TestMail;

    pub(crate) fn routes(service: Arc<TestMail>) -> Routes {
        routes![send_test_mail].with_state(service)
    }

    /// Where to send a test mail.
    #[derive(Debug, Deserialize, Validate, Schema)]
    #[serde(deny_unknown_fields)]
    pub(crate) struct TestMailRequest {
        /// The recipient (`ada@example.com` or `Ada <ada@example.com>`).
        #[schema(example = "ada@example.com")]
        pub(crate) to: String,
    }

    /// Send a test mail.
    ///
    /// Requires `mail.test`. Queues a fixed test mail (in the language of `Accept-Language`) to
    /// `to`, through this tenant's own SMTP server when it has one, else the server's: it checks
    /// the whole way a mail goes, where `POST /api/v1/kernel/settings/{name}/test` only opens the
    /// SMTP connection. The subject and text cannot be chosen. If it does not arrive, look at the
    /// connection status in the tenant settings, the `mail.send` jobs (`GET /api/v1/kernel/jobs`) and
    /// the bounce list (a suppressed address is skipped). At most 10 test mails an hour per tenant.
    #[endpoint(
        post,
        path = "/test",
        permission = "mail.test",
        operation_id = "send_test_mail",
        request_body = TestMailRequest,
        responses(
            (status = 202, description = "The test mail is queued."),
            (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
            (status = 403, description = "Missing permission `mail.test`; code `permission_denied`.", body = Problem),
            (status = 422, description = "`to` is not a mail address; see `errors`.", body = Problem),
            (status = 429, description = "Too many test mails this hour; code `mail.test_throttled`, see `Retry-After`.", body = Problem),
        )
    )]
    async fn send_test_mail(
        State(service): State<Arc<TestMail>>,
        tenant: TenantContext,
        principal: Principal,
        language: Language,
        ValidJson(request): ValidJson<TestMailRequest>,
    ) -> Result<Queued, Error> {
        service.send(&tenant, &principal, &request.to, language).await?;
        Ok(Queued)
    }
}
