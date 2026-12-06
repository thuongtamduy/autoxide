//! Đăng nhập bằng link qua email (bước 34 mục 11): không cần mật khẩu.
//!
//! - `request`: chỉ sinh `device_secret` ngẫu nhiên (khi xin gắn thiết bị) và xếp job — KHÔNG tra
//!   tài khoản trong request: trả lời như nhau, cùng thời gian, dù email có hay không.
//! - Job `auth.send_login_link`: tài khoản đang hoạt động thì phát token dùng một lần
//!   (`AUTOXIDE_AUTH_LOGIN_LINK_MINUTES`), lưu bản băm của `device_secret` trong `data`, gửi mail.
//! - `confirm`: dùng token (một lần); có gắn thiết bị thì `device_secret` phải khớp; tài khoản bật
//!   MFA thì vẫn hỏi mã như `/login`.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Realm;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::secret::{random_token, sha256};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{MailTemplate, Mailer};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_kernel::unstable::tenancy::link_token;
use autoxide_kernel::unstable::tokens::{OneTimeTokens, TokenRejection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::events;
use crate::session::{LoginOutcome, SessionService};
use crate::user::UserService;

const PURPOSE: &str = "login_link";
/// Mỗi tài khoản nhận nhiều nhất một link mỗi chừng này giây (chống dùng API để spam).
const COOLDOWN_SECONDS: i64 = 60;

fn tokens() -> OneTimeTokens {
    OneTimeTokens::new("auth")
}

const LINK_MAIL: MailTemplate = MailTemplate::new(
    "auth.mail.login_link",
    "Your sign-in link",
    "Open this link within {minutes} minutes to sign in as {email}:\n\n{link}\n\nIf you did not \
     ask for it, ignore this mail; nobody can sign in without it.",
);

const CODE_MAIL: MailTemplate = MailTemplate::new(
    "auth.mail.login_code",
    "Your sign-in token",
    "Use this token within {minutes} minutes to sign in as {email} \
     (`POST /api/v1/auth/login/link/confirm`):\n\n{token}\n\nIf you did not ask for it, ignore \
     this mail; nobody can sign in without it.",
);

/// Loại job gửi link đăng nhập.
pub(crate) const SEND_LOGIN_LINK: &str = "auth.send_login_link";

/// Job [`SEND_LOGIN_LINK`]. Mang email người hỏi — job xong thì job queue xoá payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LoginLinkJob {
    pub email: String,
    #[serde(default)]
    pub realm: Realm,
    pub language: String,
    /// Bản băm của `device_secret` khi người xin muốn gắn link vào thiết bị đang dùng.
    pub device: Option<String>,
}

impl Job for LoginLinkJob {
    const KIND: &'static str = SEND_LOGIN_LINK;
}

/// Bên chạy job [`SEND_LOGIN_LINK`].
pub(crate) struct LoginLinkMailer(pub Arc<LoginLinks>);

#[autoxide_kernel::async_trait]
impl JobHandler for LoginLinkMailer {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a login-link mail job must belong to a tenant"))?;
        let job: LoginLinkJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.send(tenant, &job).await
    }
}

pub(crate) struct LoginLinks {
    /// `AUTOXIDE_AUTH_LOGIN_LINK`: tắt thì mọi endpoint trả `auth.login_link_disabled`.
    pub enabled: bool,
    pub jobs: JobQueue,
    pub users: Arc<UserService>,
    pub sessions: Arc<SessionService>,
    pub mailer: Arc<dyn Mailer>,
    pub translations: Translations,
    pub outbox: Outbox,
    /// Link theo tên miền của khách (`kernel.public_url`).
    pub links: autoxide_kernel::unstable::tenancy::SiteLinks,
    /// Trang của giao diện, có `{token}`; `None`: mail chứa token.
    pub url: Option<String>,
    pub minutes: i64,
    pub databases: DatabaseRegistry,
}

impl LoginLinks {
    fn require_enabled(&self) -> Result<(), Error> {
        if self.enabled {
            Ok(())
        } else {
            Err(Error::not_found(
                "auth.login_link_disabled",
                "Signing in with a link is not turned on on this server (AUTOXIDE_AUTH_LOGIN_LINK).",
            ))
        }
    }

    /// Xếp việc gửi link cho `email`. Trả `device_secret` khi `bind_device` (sinh mới mỗi lần, cả
    /// khi email không có tài khoản). Như nhau dù email có hay không.
    pub(crate) async fn request(
        &self,
        tenant: &TenantContext,
        email: &str,
        realm: Realm,
        bind_device: bool,
        language: Language,
    ) -> Result<Option<String>, Error> {
        self.require_enabled()?;
        if let Some(problem) = FieldError::blank("email", email) {
            return Err(Error::validation(vec![problem]));
        }
        let secret = if bind_device { Some(random_token(32)?) } else { None };
        let job = LoginLinkJob {
            email: email.trim().to_owned(),
            realm,
            language: language.tag().to_owned(),
            device: secret.as_deref().map(sha256),
        };
        let transaction = tenant.db().begin_write().await?;
        self.jobs.enqueue(&transaction, tenant, &job, EnqueueOptions::default()).await?;
        transaction.commit().await?;
        Ok(secret)
    }

    /// Job: gửi link nếu email là của một tài khoản đang hoạt động.
    pub(crate) async fn send(
        &self,
        tenant: &TenantContext,
        job: &LoginLinkJob,
    ) -> Result<(), Error> {
        let fallback = if job.language == Language::Vi.tag() { Language::Vi } else { Language::En };
        let Some(user) = self.users.find_by_email_in(tenant, job.realm, &job.email).await? else {
            return Ok(());
        };
        if !user.is_active() {
            return Ok(());
        }
        let language = self.users.mail_language(tenant, user.id, fallback).await?;
        let subject = user.id.to_string();
        let since = now() - Duration::from_secs(COOLDOWN_SECONDS);
        let transaction = tenant.db().begin_write().await?;
        let recent = tokens().recent(&transaction, tenant, PURPOSE, &subject, since).await?;
        if !recent.is_empty() {
            transaction.commit().await?;
            return Ok(());
        }
        let ttl = Duration::from_mins(self.minutes);
        let raw = tokens()
            .issue(&transaction, tenant, PURPOSE, &subject, job.device.as_deref(), ttl)
            .await?
            .token;
        transaction.commit().await?;
        // Token trong mail mang khách: link mở trên tên miền chính vẫn tìm được khách.
        let token = link_token(tenant, &raw);
        let minutes = self.minutes.to_string();
        let page = self.links.link(tenant, &crate::links::LOGIN_LINK, self.url.as_deref()).await?;
        let mail = match &page {
            Some(url) => {
                let link = url.replace("{token}", &token);
                let params =
                    [("email", user.email.as_str()), ("minutes", &minutes), ("link", &link)];
                LINK_MAIL.mail(&user.email, &self.translations, language, &params)
            }
            None => {
                let params =
                    [("email", user.email.as_str()), ("minutes", &minutes), ("token", &token)];
                CODE_MAIL.mail(&user.email, &self.translations, language, &params)
            }
        };
        self.mailer.send(tenant, mail).await
    }

    /// Đăng nhập bằng `token` lấy từ mail. Khách lấy từ token (`request`: khách của request nếu
    /// biết). Trả khách và kết quả như `/login` (token, hay cần mã MFA).
    pub(crate) async fn confirm(
        &self,
        request: Option<&TenantContext>,
        token: &str,
        device_secret: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<(TenantContext, LoginOutcome), Error> {
        self.require_enabled()?;
        if let Some(problem) = FieldError::blank("token", token) {
            return Err(Error::validation(vec![problem]));
        }
        let Some((tenant, raw)) = crate::token::resolve(&self.databases, request, token).await?
        else {
            return Err(invalid().with_reason(TokenRejection::Unknown.as_str()));
        };
        let consumed = crate::token::consume_once(&tokens(), &tenant, PURPOSE, raw).await?;
        let Some(consumed) = consumed else {
            let why = tokens().rejection(&tenant.db().read(), &tenant, PURPOSE, raw).await?;
            return Err(invalid().with_reason(why.as_str()));
        };
        // Link gắn thiết bị: chỉ thiết bị giữ `device_secret` dùng được (link bị chặn giữa đường
        // vô dụng). Token đã bị dùng: thử sai không được thử lại.
        if let Some(expected) = consumed.data.as_deref()
            && device_secret.map(sha256).as_deref() != Some(expected)
        {
            return Err(invalid().with_reason("device"));
        }
        let user_id: Uuid = consumed.subject.parse().map_err(|_| invalid())?;
        let transaction = tenant.db().begin_write().await?;
        if self.claim_unverified(&transaction, &tenant, user_id).await? == Claim::PasskeyOnly {
            transaction.rollback().await?;
            return Err(passkey_only());
        }
        let event = events::LoginLinkUsed::default();
        self.outbox
            .record(
                &transaction,
                &tenant,
                Actor::user(user_id),
                events::user_subject(user_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        let outcome = self.sessions.login_with_link(&tenant, user_id, user_agent).await?;
        Ok((tenant, outcome))
    }
}

/// Kết quả của [`LoginLinks::claim_unverified`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Không đổi gì: email đã xác minh, không có email, tài khoản bị khoá, hay đã bật TOTP.
    Unchanged,
    /// Người mở link nhận tài khoản: email đã xác minh, mọi cửa vào cũ bị gỡ.
    Claimed,
    /// Chưa xác minh, passkey là yếu tố thứ hai duy nhất của role đòi MFA: link không mở phiên.
    PasskeyOnly,
}

impl LoginLinks {
    /// Tài khoản chưa ai xác minh email mà link gửi tới email đó vừa được mở: người mở mới là chủ
    /// email. Đánh dấu email đã xác minh và khoá mọi cửa đặt trước khi email được xác minh
    /// (`UserService::lock_out_in`: mật khẩu, phiên, passkey, API key, TOTP bật dở, liên kết ngoài,
    /// token đang chờ như đổi email) — vì có thể do người khác đăng ký trước bằng email này đặt.
    /// Tài khoản đã xác minh: không đổi gì.
    ///
    /// Tài khoản đã có yếu tố thứ hai: KHÔNG nhận, không đổi gì — giữ hộp thư không đủ để gỡ yếu tố
    /// thứ hai, nếu không link đăng nhập thành đường vượt MFA (gỡ TOTP rồi `login_verified` mở phiên
    /// không hỏi mã). Bật TOTP: link đăng nhập như tài khoản đã xác minh (hỏi mã). Passkey là yếu tố
    /// thứ hai duy nhất của role đòi MFA (`role::passkey_required_on`, cùng điều kiện đặt lại mật
    /// khẩu qua mail giữ passkey): [`Claim::PasskeyOnly`], bên gọi từ chối như `login_verified`.
    /// Passkey của tài khoản không giữ role đó không phải yếu tố thứ hai (đặt lại mật khẩu cũng gỡ
    /// nó): nhận như thường. Tài khoản bị khoá: không đổi gì (`login_verified` từ chối).
    async fn claim_unverified(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Claim, Error> {
        use crate::user::entity::UserRow;
        let Some(account) = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .for_update()
            .one()
            .await?
        else {
            return Ok(Claim::Unchanged);
        };
        if account.email_verified_at.is_some()
            || account.email.is_empty()
            || account.disabled_at.is_some()
        {
            return Ok(Claim::Unchanged);
        }
        if crate::mfa::totp_enabled_in(transaction, user_id).await? {
            tracing::info!(%user_id, "unverified account kept: it has TOTP");
            return Ok(Claim::Unchanged);
        }
        if crate::role::passkey_required_on(transaction, user_id).await? {
            tracing::info!(%user_id, "unverified account kept: its passkey is a required second factor");
            return Ok(Claim::PasskeyOnly);
        }
        let now = now();
        transaction
            .update::<UserRow>()
            .set(UserRow::EMAIL_VERIFIED_AT, Some(now))
            .set(UserRow::UPDATED_AT, now)
            .filter(UserRow::ID.eq(user_id))
            .exec()
            .await?;
        self.users.lock_out_in(tenant, transaction, Actor::user(user_id), user_id).await?;
        tracing::info!(%user_id, "unverified account claimed by its email owner");
        Ok(Claim::Claimed)
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

fn passkey_only() -> Error {
    Error::forbidden(
        "auth.login_link_passkey_required",
        "This account's email is not verified yet and a passkey is its only second step for a role \
         requiring two-step sign-in: sign in with the passkey.",
    )
}

fn invalid() -> Error {
    Error::unauthenticated(
        "auth.login_link_invalid",
        "This sign-in link is wrong, already used or expired; ask for a new one.",
    )
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::time::Timestamp;
    use std::sync::Arc;

    use autoxide_kernel::access::Realm;
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::i18n::Language;
    use autoxide_testkit::TestDatabase;

    use super::{LoginLinkJob, LoginLinks, SEND_LOGIN_LINK};
    use crate::http::test_support::PASSWORD;
    use crate::session::LoginOutcome;
    use crate::testing::{Services, last_token, services, take_jobs};
    use crate::user::NewUser;

    fn links(services: &Services, enabled: bool) -> LoginLinks {
        LoginLinks {
            enabled,
            jobs: autoxide_kernel::job::JobQueue::new("auth"),
            users: services.users.clone(),
            sessions: services.sessions.clone(),
            mailer: services.mails.clone(),
            translations: autoxide_kernel::i18n::Translations::default(),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            links: Default::default(),
            url: None,
            minutes: 15,
            databases: autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(
                services.database.clone(),
            ),
        }
    }

    async fn ada(services: &Services) -> uuid::Uuid {
        let input = NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id
    }

    /// Chạy các job gửi link đang chờ như worker.
    async fn send(services: &Services, links: &LoginLinks) {
        for payload in take_jobs(services, SEND_LOGIN_LINK).await {
            let job: LoginLinkJob = serde_json::from_str(&payload).unwrap();
            links.send(&services.tenant, &job).await.unwrap();
        }
    }

    fn sent(services: &Services) -> usize {
        services.mails.sent().len()
    }

    #[tokio::test]
    async fn link_dang_nhap_tra_loi_nhu_nhau_du_email_khong_co() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            ada(&services).await;
            let off = links(&services, false);
            let refused = off
                .request(&services.tenant, "ada@example.com", Realm::Staff, false, Language::En)
                .await;
            assert_eq!(refused.unwrap_err().code(), "auth.login_link_disabled");

            let links = links(&services, true);
            let tenant = &services.tenant;
            for email in ["ada@example.com", "nobody@example.com"] {
                let plain =
                    links.request(tenant, email, Realm::Staff, false, Language::En).await.unwrap();
                assert_eq!(plain, None);
                let bound =
                    links.request(tenant, email, Realm::Staff, true, Language::En).await.unwrap();
                assert_eq!(bound.map(|secret| secret.len()), Some(43), "{email}");
            }
            // Mỗi request một job, như nhau; mail chỉ tới tài khoản có thật (một lần, giãn cách).
            assert_eq!(take_jobs(&services, SEND_LOGIN_LINK).await.len(), 4);
            links
                .request(tenant, "ada@example.com", Realm::Staff, false, Language::En)
                .await
                .unwrap();
            links
                .request(tenant, "nobody@example.com", Realm::Staff, false, Language::En)
                .await
                .unwrap();
            send(&services, &links).await;
            assert_eq!(sent(&services), 1);
            let (_, outcome) =
                links.confirm(Some(tenant), &last_token(&services), None, None).await.unwrap();
            assert!(matches!(outcome, LoginOutcome::Tokens(_)));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn link_dang_nhap_van_hoi_mfa() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let user = ada(&services).await;
            // Email đã xác minh: link không gỡ TOTP (chỉ gỡ cửa của tài khoản chưa xác minh).
            let (tenant, email) = (&services.tenant, "ada@example.com");
            let transaction = tenant.db().begin_write().await.unwrap();
            let now = Timestamp::now();
            services.users.apply_verified_email(&transaction, user, email, now).await.unwrap();
            transaction.commit().await.unwrap();
            let setup =
                services.mfa.start_totp(&services.tenant, user, "ada@example.com").await.unwrap();
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
            let code = crate::mfa::service::tests::code_at(&setup.secret, now);
            services.mfa.confirm_totp(&services.tenant, user, &code, None).await.unwrap();
            let links = links(&services, true);
            links
                .request(&services.tenant, "ada@example.com", Realm::Staff, false, Language::En)
                .await
                .unwrap();
            send(&services, &links).await;
            let (_, outcome) = links
                .confirm(Some(&services.tenant), &last_token(&services), None, None)
                .await
                .unwrap();
            assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }), "link không bỏ qua MFA");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn link_gan_thiet_bi_sai_secret_bi_tu_choi() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            ada(&services).await;
            let links = links(&services, true);
            let tenant = &services.tenant;
            let secret = links
                .request(tenant, "ada@example.com", Realm::Staff, true, Language::En)
                .await
                .unwrap()
                .unwrap();
            send(&services, &links).await;
            let token = last_token(&services);
            let wrong = links.confirm(Some(tenant), &token, Some("not the secret"), None).await;
            assert_eq!(wrong.unwrap_err().code(), "auth.login_link_invalid");
            // Token đã bị dùng: secret đúng cũng không cứu được (không đoán thử mãi).
            let late = links.confirm(Some(tenant), &token, Some(&secret), None).await;
            assert_eq!(late.unwrap_err().code(), "auth.login_link_invalid");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn link_dang_nhap_dung_mot_lan_dong_thoi() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            ada(&services).await;
            let links = Arc::new(links(&services, true));
            links
                .request(&services.tenant, "ada@example.com", Realm::Staff, false, Language::En)
                .await
                .unwrap();
            send(&services, &links).await;
            let token = last_token(&services);
            let mut tasks = Vec::new();
            for _ in 0..8 {
                let (links, tenant, token) =
                    (links.clone(), services.tenant.clone(), token.clone());
                tasks.push(tokio::spawn(async move {
                    links.confirm(Some(&tenant), &token, None, None).await.is_ok()
                }));
            }
            let mut won = 0;
            for task in tasks {
                won += usize::from(task.await.unwrap());
            }
            assert_eq!(won, 1);
        })
        .await
        .unwrap();
    }

    /// Tài khoản chưa xác minh email (có thể do người khác đăng ký trước): mở link gửi tới email đó
    /// thì email thành đã xác minh và mật khẩu, phiên đặt trước đó bị gỡ.
    #[tokio::test]
    async fn link_tren_tai_khoan_chua_xac_minh_go_mat_khau_cu() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let tenant = &services.tenant;
            let id = ada(&services).await;
            let early = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
            let LoginOutcome::Tokens(early) = early.unwrap() else { panic!("không MFA") };
            let links = links(&services, true);
            links
                .request(tenant, "ada@example.com", Realm::Staff, false, Language::En)
                .await
                .unwrap();
            send(&services, &links).await;
            let token = last_token(&services);
            links.confirm(Some(tenant), &token, None, None).await.unwrap();
            let user = services.users.get(tenant, id).await.unwrap().unwrap();
            assert!(user.email_verified_at.is_some(), "email đã xác minh");
            let again = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
            assert!(again.is_err(), "mật khẩu đặt trước khi xác minh bị gỡ");
            let refreshed = services.sessions.refresh(Some(tenant), &early.refresh_token).await;
            assert!(refreshed.is_err(), "phiên cũ bị thu hồi");
        })
        .await
        .unwrap();
    }

    /// Bật TOTP cho `user` (chưa xác minh email).
    async fn enable_totp(services: &Services, user: uuid::Uuid) {
        let setup =
            services.mfa.start_totp(&services.tenant, user, "ada@example.com").await.unwrap();
        let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
        let code = crate::mfa::service::tests::code_at(&setup.secret, now);
        services.mfa.confirm_totp(&services.tenant, user, &code, None).await.unwrap();
    }

    /// Mở link vừa gửi tới ada.
    async fn open_link(services: &Services, links: &LoginLinks) -> LoginOutcome {
        let tenant = &services.tenant;
        links.request(tenant, "ada@example.com", Realm::Staff, false, Language::En).await.unwrap();
        send(services, links).await;
        let (_, outcome) =
            links.confirm(Some(tenant), &last_token(services), None, None).await.unwrap();
        outcome
    }

    /// Tài khoản chưa xác minh email mà đã bật TOTP: link KHÔNG gỡ TOTP, vẫn hỏi mã; mật khẩu,
    /// TOTP còn nguyên, email vẫn chưa xác minh.
    #[tokio::test]
    async fn link_tren_tai_khoan_chua_xac_minh_co_totp_van_hoi_mfa() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let tenant = &services.tenant;
            let id = ada(&services).await;
            enable_totp(&services, id).await;
            let links = links(&services, true);
            let outcome = open_link(&services, &links).await;
            assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }), "link không vượt MFA");
            assert!(services.mfa.status(tenant, id).await.unwrap().totp_enabled, "TOTP còn");
            let user = services.users.get(tenant, id).await.unwrap().unwrap();
            assert!(user.email_verified_at.is_none(), "không nhận tài khoản");
            let again = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
            assert!(matches!(again.unwrap(), LoginOutcome::MfaRequired { .. }), "mật khẩu còn");
        })
        .await
        .unwrap();
    }

    /// Tài khoản chưa xác minh email, giữ role đòi MFA và passkey là yếu tố thứ hai duy nhất: link không
    /// gỡ passkey hay mật khẩu, và không mở phiên (`auth.login_link_passkey_required`).
    #[tokio::test]
    async fn link_tren_tai_khoan_chua_xac_minh_co_passkey_giu_nguyen() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let tenant = &services.tenant;
            let id = ada(&services).await;
            crate::session::grant_mfa_role_and_passkey(&services, id).await;
            let links = links(&services, true);
            links
                .request(tenant, "ada@example.com", Realm::Staff, false, Language::En)
                .await
                .unwrap();
            send(&services, &links).await;
            let refused = links.confirm(Some(tenant), &last_token(&services), None, None).await;
            assert_eq!(refused.unwrap_err().code(), "auth.login_link_passkey_required");
            assert!(crate::role::passkey_required(tenant, id).await.unwrap(), "passkey còn");
            let user = services.users.get(tenant, id).await.unwrap().unwrap();
            assert!(user.email_verified_at.is_none(), "không nhận tài khoản");
            let again = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
            assert_eq!(again.unwrap_err().code(), "auth.passkey_required", "mật khẩu còn");
        })
        .await
        .unwrap();
    }

    /// Passkey của tài khoản không giữ role đòi MFA không phải yếu tố thứ hai (đặt lại mật khẩu qua mail
    /// cũng gỡ nó): link nhận tài khoản chưa xác minh như thường.
    #[tokio::test]
    async fn link_nhan_tai_khoan_chua_xac_minh_co_passkey_khong_role_mfa() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let tenant = &services.tenant;
            let id = ada(&services).await;
            let mut device = crate::passkey::testing::SoftAuthenticator::new(3);
            let ceremony =
                services.passkeys.start_registration(tenant, id, PASSWORD).await.unwrap();
            let credential = device.register(&ceremony.options);
            services
                .passkeys
                .finish_registration(tenant, id, ceremony.id, "Laptop", &credential)
                .await
                .unwrap();
            let links = links(&services, true);
            let outcome = open_link(&services, &links).await;
            assert!(matches!(outcome, LoginOutcome::Tokens(_)));
            let user = services.users.get(tenant, id).await.unwrap().unwrap();
            assert!(user.email_verified_at.is_some(), "đã nhận tài khoản");
            let transaction = tenant.db().begin_write().await.unwrap();
            assert!(!crate::passkey::any_in(&transaction, id).await.unwrap(), "passkey bị gỡ");
            transaction.rollback().await.unwrap();
        })
        .await
        .unwrap();
    }

    /// TOTP bật dở (chưa xác nhận) không phải yếu tố thứ hai: link vẫn nhận tài khoản và bỏ nó.
    #[tokio::test]
    async fn link_nhan_tai_khoan_chua_xac_minh_co_totp_bat_do() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let tenant = &services.tenant;
            let id = ada(&services).await;
            services.mfa.start_totp(tenant, id, "ada@example.com").await.unwrap();
            let links = links(&services, true);
            let outcome = open_link(&services, &links).await;
            assert!(matches!(outcome, LoginOutcome::Tokens(_)));
            let user = services.users.get(tenant, id).await.unwrap().unwrap();
            assert!(user.email_verified_at.is_some(), "đã nhận tài khoản");
            let transaction = tenant.db().begin_write().await.unwrap();
            assert!(!crate::mfa::totp_enabled_in(&transaction, id).await.unwrap());
            transaction.rollback().await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Tài khoản mới chưa xác minh `email`, mật khẩu [`PASSWORD`], và token link đăng nhập của nó.
    async fn fresh_with_link(
        services: &Services,
        links: &LoginLinks,
        email: &str,
    ) -> (uuid::Uuid, String) {
        let tenant = &services.tenant;
        let input = NewUser {
            email: email.to_owned(),
            name: "User".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let id = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
        links.request(tenant, email, Realm::Staff, false, Language::En).await.unwrap();
        send(services, links).await;
        (id, last_token(services))
    }

    /// Bật TOTP đồng thời với link nhận tài khoản chưa xác minh (hai task riêng, xuất phát cùng lúc qua
    /// barrier): hoặc TOTP bật trước và link hỏi mã, hoặc link nhận trước và việc bật TOTP thất bại —
    /// không bao giờ mở phiên không hỏi mã trong khi TOTP vẫn bật, hay gỡ TOTP vừa bật.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bat_totp_dong_thoi_voi_link_nhan_tai_khoan() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let links = Arc::new(links(&services, true));
            for round in 0..8 {
                let email = format!("user{round}@example.com");
                let (id, token) = fresh_with_link(&services, &links, &email).await;
                let tenant = services.tenant.clone();
                let setup = services.mfa.start_totp(&tenant, id, &email).await.unwrap();
                let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
                let code = crate::mfa::service::tests::code_at(&setup.secret, now);
                let barrier = Arc::new(tokio::sync::Barrier::new(2));
                let enable = tokio::spawn({
                    let (mfa, tenant, barrier) =
                        (services.mfa.clone(), tenant.clone(), barrier.clone());
                    async move {
                        barrier.wait().await;
                        mfa.confirm_totp(&tenant, id, &code, None).await.is_ok()
                    }
                });
                let open = tokio::spawn({
                    let (links, tenant, barrier) = (links.clone(), tenant.clone(), barrier);
                    async move {
                        barrier.wait().await;
                        links.confirm(Some(&tenant), &token, None, None).await.map(|(_, o)| o)
                    }
                });
                let (enabled, outcome) = (enable.await.unwrap(), open.await.unwrap().unwrap());
                let on = services.mfa.status(&tenant, id).await.unwrap().totp_enabled;
                assert_eq!(on, enabled, "vòng {round}");
                if on {
                    assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }), "vòng {round}");
                }
            }
        })
        .await
        .unwrap();
    }

    /// Thêm passkey (yếu tố thứ hai của role đòi MFA) đồng thời với link nhận tài khoản chưa xác minh: hoặc
    /// passkey vào trước và link bị từ chối, passkey còn; hoặc link nhận trước và việc thêm passkey thất bại.
    /// Không bao giờ link mở phiên mà passkey vẫn còn, hay passkey vừa thêm bị gỡ âm thầm.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn them_passkey_dong_thoi_voi_link_nhan_tai_khoan() {
        TestDatabase::run(async |test| {
            let services = services(test).await;
            let links = Arc::new(links(&services, true));
            let role = crate::role::RoleInput {
                denies: Vec::new(),
                requires_mfa: true,
                name: "treasurer".to_owned(),
                description: String::new(),
                permissions: vec!["auth.users.read".to_owned()],
                grants: Vec::new(),
            };
            let role =
                services.roles.create(&services.tenant, Actor::system(), role).await.unwrap();
            for round in 0..8u8 {
                let email = format!("user{round}@example.com");
                let (id, token) = fresh_with_link(&services, &links, &email).await;
                let tenant = services.tenant.clone();
                services
                    .roles
                    .set_user_roles(&tenant, Actor::system(), id, vec![role.id])
                    .await
                    .unwrap();
                let mut device = crate::passkey::testing::SoftAuthenticator::new(round + 1);
                let ceremony =
                    services.passkeys.start_registration(&tenant, id, PASSWORD).await.unwrap();
                let credential = device.register(&ceremony.options);
                let barrier = Arc::new(tokio::sync::Barrier::new(2));
                let add = tokio::spawn({
                    let (passkeys, tenant, barrier) =
                        (services.passkeys.clone(), tenant.clone(), barrier.clone());
                    async move {
                        barrier.wait().await;
                        passkeys
                            .finish_registration(&tenant, id, ceremony.id, "Laptop", &credential)
                            .await
                            .is_ok()
                    }
                });
                let open = tokio::spawn({
                    let (links, tenant, barrier) = (links.clone(), tenant.clone(), barrier);
                    async move {
                        barrier.wait().await;
                        links.confirm(Some(&tenant), &token, None, None).await.map(|(_, o)| o)
                    }
                });
                let (added, opened) = (add.await.unwrap(), open.await.unwrap());
                let transaction = tenant.db().begin_write().await.unwrap();
                let present = crate::passkey::any_in(&transaction, id).await.unwrap();
                transaction.rollback().await.unwrap();
                assert_eq!(present, added, "vòng {round}");
                if present {
                    let code = opened.err().map(|error| error.code().to_owned());
                    assert_eq!(code.as_deref(), Some("auth.login_link_passkey_required"));
                } else {
                    assert!(matches!(opened.unwrap(), LoginOutcome::Tokens(_)), "vòng {round}");
                }
            }
        })
        .await
        .unwrap();
    }
}
