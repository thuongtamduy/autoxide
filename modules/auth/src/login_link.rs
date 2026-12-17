//! Đăng nhập bằng link qua email: không cần mật khẩu.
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
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::tenancy::link_token;
use autoxide_kernel::unstable::throttle::Throttle;
use autoxide_kernel::unstable::tokens::{OneTimeTokens, TokenRejection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::events;
use crate::session::{LoginOutcome, SessionService};
use crate::user::UserService;

const PURPOSE: &str = "login_link";
/// Mỗi tài khoản nhận nhiều nhất một link mỗi chừng này giây (chống dùng API để spam).
const COOLDOWN_SECONDS: i64 = 60;
/// Số link GẮN THIẾT BỊ tối đa gửi cho một tài khoản trong [`LINKS_WINDOW_SECONDS`].
const BOUND_LINKS_PER_WINDOW: u32 = 10;
const LINKS_WINDOW_SECONDS: u64 = 3600;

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
    pub tenants: TenantDirectory,
    /// Chống spam của form công khai (`AUTOXIDE_AUTH_ANTISPAM`).
    pub forms: crate::antispam::PublicForms,
    /// Gói của khách: khách đang chỉ đọc theo gói thì link không nhận tài khoản chưa xác minh.
    pub entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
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
        proof: crate::antispam::FormProof<'_>,
    ) -> Result<Option<String>, Error> {
        self.require_enabled()?;
        if let Some(problem) = FieldError::blank("email", email) {
            return Err(Error::validation(vec![problem]));
        }
        let pass = self.forms.check(tenant, crate::antispam::Form::LoginLink, proof, None).await?;
        let secret = if bind_device { Some(random_token(32)?) } else { None };
        let job = LoginLinkJob {
            email: email.trim().to_owned(),
            realm,
            language: language.tag().to_owned(),
            device: secret.as_deref().map(sha256),
        };
        let transaction = tenant.db().begin_write().await?;
        // Token form đã dùng: trả lời như lần đầu (secret mới, vô dụng), không xếp mail thứ hai.
        if !pass.claim_in(&transaction, tenant).await? {
            transaction.rollback().await?;
            return Ok(secret);
        }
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
        // Khách chỉ cho đăng nhập qua SSO: không gửi link (link cũng không mở phiên được).
        if !user.is_active() || self.users.tenant_policy().sso_only_for(tenant, &user).await? {
            return Ok(());
        }
        let language = self.users.mail_language(tenant, user.id, fallback).await?;
        let subject = user.id.to_string();
        let since = now() - Duration::from_secs(COOLDOWN_SECONDS);
        // Link không gắn thiết bị: giãn cách bên dưới đủ giới hạn số mail. Link gắn thiết bị mỗi lần một ràng buộc mới
        // nên không bao giờ bị giãn cách bỏ qua: trần riêng theo tài khoản (đếm trước transaction ghi — bảng hạn mức ghi
        // bằng kết nối riêng); người lạ dùng hết trần này không chặn được link không gắn thiết bị của chủ.
        if job.device.is_some() {
            let window = std::time::Duration::from_secs(LINKS_WINDOW_SECONDS);
            let throttle = Throttle::new("auth", BOUND_LINKS_PER_WINDOW, window)?;
            if !throttle.hit(tenant, &format!("login-link-bound:{}", user.id)).await?.is_allowed() {
                return Ok(());
            }
        }
        let transaction = tenant.db().begin_write().await?;
        // Tài khoản tự đăng ký chưa xác minh: ngân sách thư thường, như thư xác minh của nó (ai cũng tạo được hàng loạt).
        let account = !crate::pending_registration::is_pending_in(&transaction, user.id).await?;
        let recent = tokens().recent(&transaction, tenant, PURPOSE, &subject, since).await?;
        // Giãn cách chỉ khi link vừa gửi có CÙNG ràng buộc thiết bị (cùng gắn với thiết bị này, hay cùng không gắn):
        // link đó dùng được cho người xin lần này. Link vừa gửi gắn thiết bị khác (người lạ xin bằng email của chủ) thì
        // vẫn gửi link mới — không thì người lạ xin mỗi phút là chủ không bao giờ nhận được link dùng được.
        if recent.iter().any(|token| token.data == job.device) {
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
        // Thư tài khoản: ngân sách gửi riêng, thư thường không làm nó chờ quá hạn của link.
        let mail = if account { mail.account() } else { mail };
        self.mailer.send(tenant, mail.to_user(user.id)).await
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
        let Some((tenant, raw)) = crate::token::resolve(&self.tenants, request, token).await?
        else {
            return Err(invalid().with_reason(TokenRejection::Unknown.as_str()));
        };
        // Dùng token và nhận tài khoản trong CÙNG transaction: khách chỉ đọc từ chối việc nhận tài khoản thì huỷ cả
        // transaction, link còn nguyên để dùng lại khi khách ghi được. Khoá dòng người dùng TRƯỚC dòng token (thứ tự
        // khoá chung: đổi mật khẩu, khoá tài khoản khoá người dùng rồi mới thu hồi token của họ); xem token (không khoá)
        // để biết là ai.
        // Khách ghi được không (gói / trạng thái khách) đọc TRƯỚC transaction ghi (không đọc gói khi đang giữ khoá); chỉ
        // dùng khi link nhận tài khoản chưa xác minh.
        let read_only = autoxide_kernel::unstable::tenancy::ensure_writable_from_token(
            &tenant,
            &self.entitlements,
        )
        .await
        .err();
        let transaction = tenant.db().begin_write().await?;
        let peeked = tokens().peek(&transaction, &tenant, PURPOSE, raw).await?;
        if let Some(user_id) = peeked.and_then(|token| token.subject.parse::<Uuid>().ok()) {
            crate::user::lock_row_in(&transaction, user_id).await?;
            // Khách chỉ cho đăng nhập qua SSO: từ chối TRƯỚC khi tiêu link (không ghi "đã dùng link", không nhận tài khoản).
            if let Some(user) = self.users.get_latest(&tenant, user_id).await?
                && self.users.tenant_policy().sso_only_for(&tenant, &user).await?
            {
                transaction.rollback().await?;
                return Err(crate::session::sso_required());
            }
        }
        let consumed = tokens().consume(&transaction, &tenant, PURPOSE, raw).await?;
        let Some(consumed) = consumed else {
            let why = tokens().rejection(&transaction, &tenant, PURPOSE, raw).await?;
            transaction.rollback().await?;
            return Err(invalid().with_reason(why.as_str()));
        };
        // Link gắn thiết bị: chỉ thiết bị giữ `device_secret` dùng được (link bị chặn giữa đường
        // vô dụng). Token đã bị dùng: thử sai không được thử lại.
        if let Some(expected) = consumed.data.as_deref()
            && device_secret.map(sha256).as_deref() != Some(expected)
        {
            transaction.commit().await?;
            return Err(invalid().with_reason("device"));
        }
        let Ok(user_id) = consumed.subject.parse::<Uuid>() else {
            transaction.commit().await?;
            return Err(invalid());
        };
        if self.claim_unverified(&transaction, &tenant, user_id, read_only).await?
            == Claim::PasskeyOnly
        {
            // Không đổi gì ngoài việc dùng token (như trước: token đã dùng thì không thử lại được).
            transaction.commit().await?;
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
        // Mật khẩu lúc link được tiêu (dòng người dùng đang khoá, sau cả lần nhận tài khoản): phiên chỉ mở khi nó chưa đổi.
        let password_hash = password_hash_in(&transaction, user_id).await?;
        transaction.commit().await?;
        let outcome =
            self.sessions
                .login_with_link(&tenant, user_id, password_hash, user_agent)
                .await
                .map_err(|error| {
                    if error.code() == "auth.invalid_credentials" { invalid() } else { error }
                })?;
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
    /// thứ hai, nếu không link đăng nhập thành đường vượt MFA (gỡ TOTP rồi `login_with_link` mở phiên
    /// không hỏi mã). Bật TOTP: link đăng nhập như tài khoản đã xác minh (hỏi mã). Passkey là yếu tố
    /// thứ hai duy nhất của role đòi MFA (`role::passkey_required_on`, cùng điều kiện đặt lại mật
    /// khẩu qua mail giữ passkey): [`Claim::PasskeyOnly`], bên gọi từ chối như `login_with_link`.
    /// Passkey của tài khoản không giữ role đó không phải yếu tố thứ hai (đặt lại mật khẩu cũng gỡ
    /// nó): nhận như thường. Tài khoản bị khoá: không đổi gì (`login_with_link` từ chối). `read_only`: lỗi khách
    /// không ghi được, bên gọi kiểm trước transaction.
    async fn claim_unverified(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
        read_only: Option<Error>,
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
        // Tài khoản tự đăng ký chưa xác minh: yếu tố thứ hai (nếu có) do người đăng ký đặt, không chứng minh gì về chủ
        // hộp thư — nhận tài khoản và gỡ hết, kể cả TOTP / passkey (khác tài khoản do quản trị viên tạo bên dưới).
        if crate::pending_registration::is_pending_in(transaction, user_id).await? {
            if let Some(error) = read_only {
                return Err(error);
            }
            crate::pending_registration::claim_pending_in(
                &self.users,
                tenant,
                transaction,
                user_id,
            )
            .await?;
            return Ok(Claim::Claimed);
        }
        if crate::mfa::totp_enabled_in(transaction, user_id).await? {
            tracing::info!(%user_id, "unverified account kept: it has TOTP");
            return Ok(Claim::Unchanged);
        }
        let all_staff = self.users.mfa_policy().all_staff(tenant).await?;
        if crate::role::passkey_required_on(transaction, user_id, all_staff).await? {
            tracing::info!(%user_id, "unverified account kept: its passkey is a required second factor");
            return Ok(Claim::PasskeyOnly);
        }
        // Nhận tài khoản đổi dữ liệu của khách (email đã xác minh, gỡ mọi cửa vào cũ): khách chỉ đọc (dời database,
        // sao lưu, gói chỉ đọc) thì không — khách lấy từ token (request không nêu khách) không qua chốt của kernel.
        // Đăng nhập thường (tài khoản đã xác minh) vẫn được, như `/login`. Lỗi ở đây: bên gọi huỷ transaction, token
        // còn nguyên. `read_only`: kết quả kiểm bên gọi làm trước transaction.
        if let Some(error) = read_only {
            return Err(error);
        }
        let now = now();
        transaction
            .update::<UserRow>()
            .set(UserRow::EMAIL_VERIFIED_AT, Some(now))
            .set(UserRow::UPDATED_AT, now)
            .filter(UserRow::ID.eq(user_id))
            .exec()
            .await?;
        crate::pending_registration::clear_pending_in(transaction, user_id).await?;
        self.users.lock_out_in(tenant, transaction, Actor::user(user_id), user_id).await?;
        tracing::info!(%user_id, "unverified account claimed by its email owner");
        Ok(Claim::Claimed)
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// Hash mật khẩu của người dùng `user_id` đọc trong `transaction` (`None`: không có mật khẩu hay không có tài khoản).
async fn password_hash_in(transaction: &TenantTx, user_id: Uuid) -> Result<Option<String>, Error> {
    use crate::user::entity::UserRow;
    Ok(transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .one()
        .await?
        .and_then(|row| row.password_hash))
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
#[path = "login_link_tests.rs"]
mod tests;
