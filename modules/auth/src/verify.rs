//! Xác minh email qua mail.
//!
//! - Tài khoản mới (tự đăng ký hay do quản trị viên tạo qua API) nhận một mail chứa
//!   token; người dùng đã đăng nhập xin gửi lại được.
//! - Đổi email: cần mật khẩu hiện tại; mail đi tới địa chỉ MỚI, và email chỉ đổi khi
//!   token trong mail đó được xác nhận — không ai đổi được email sang địa chỉ không phải
//!   của mình.
//! - `confirm(token)`: token đúng, chưa dùng, chưa hết hạn thì ghi nhận email đã xác
//!   minh (và thay email nếu là đổi email); mọi token xác minh khác của người đó hết
//!   hiệu lực. Email đổi thì địa chỉ cũ nhận mail báo kèm cách báo "không phải tôi"
//!   (`email_report.rs`).

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::mail::{MailTemplate, Mailer};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::link_token;
use autoxide_kernel::unstable::tokens::{OneTimeTokens, TokenRejection};
use uuid::Uuid;

use crate::api::User;
use crate::email_report::EmailChangedJob;
use crate::events;
use crate::pending_registration::{Claim, claim_unverified_in};
use crate::role::By;
use crate::session::SessionService;
use crate::user::{self, UserService};

/// Token sống chừng này: mail xác minh hay bị đọc muộn hơn mail đặt lại mật khẩu.
const TOKEN_HOURS: i64 = 24;
/// Mỗi địa chỉ nhận nhiều nhất một mail mỗi chừng này giây (chống dùng API để spam).
const COOLDOWN_SECONDS: i64 = 60;
/// Mục đích của token trong bảng `auth_tokens` (kernel): `subject` là ID người dùng,
/// `data` là địa chỉ email đang xác minh.
const PURPOSE: &str = "email_verification";

fn tokens() -> OneTimeTokens {
    OneTimeTokens::new("auth")
}

/// Mail tới chủ email đã có tài khoản khi ai đó đăng ký lại bằng email này:
/// `POST /registrations` trả lời như nhau dù email đã có hay chưa.
const REGISTRATION_EXISTING: MailTemplate = MailTemplate::new(
    "auth.mail.registration_existing",
    "Someone tried to create an account with your email",
    "Someone tried to create a new account with {email}, which already has one. If it was you, \
     sign in, or reset your password if you forgot it. If not, ignore this mail: nothing changed.",
);

/// Mail tới chủ email đã có tài khoản khi người dùng KHÁC xin đổi email sang địa chỉ này: `POST /me/email` trả lời như
/// nhau dù địa chỉ đã có tài khoản hay chưa (không lộ email nào có tài khoản).
const EMAIL_CHANGE_EXISTING: MailTemplate = MailTemplate::new(
    "auth.mail.email_change_existing",
    "Someone tried to use your email for another account",
    "Someone tried to change the email of another account to {email}, which already has an \
     account. Nothing changed, and your account is not affected. If you did this, sign in with \
     this address instead.",
);

/// Số lần một người dùng xin đổi email trong [`CHANGE_WINDOW_SECONDS`]: mỗi lần gửi một mail tới địa chỉ mới (hay mail
/// báo tới chủ địa chỉ), nên giới hạn để tài khoản không thành công cụ gửi mail hàng loạt.
const CHANGES_PER_WINDOW: u32 = 5;
const CHANGE_WINDOW_SECONDS: u64 = 3600;

const VERIFY_LINK: MailTemplate = MailTemplate::new(
    "auth.mail.verify_email_link",
    "Confirm your email address",
    "Confirm that {email} is your email address by opening this link within {hours} \
     hours:\n\n{link}\n\nIf you already sign in to this account, open the link while signed in: otherwise its \
     password is removed and we send you a mail to choose a new one.\n\nIf you did not ask for this, ignore this mail.",
);

const VERIFY_CODE: MailTemplate = MailTemplate::new(
    "auth.mail.verify_email_code",
    "Confirm your email address",
    "Confirm that {email} is your email address with this verification token within {hours} \
     hours (`POST /api/v1/auth/email-verification/confirm`):\n\n{token}\n\nIf you already sign in to this account, send \
     it while signed in: otherwise its password is removed and we send you a mail to choose a new one.\n\nIf you did not ask \
     for this, ignore this mail.",
);

pub(crate) struct EmailVerifications {
    pub users: Arc<UserService>,
    pub sessions: Arc<SessionService>,
    pub mailer: Arc<dyn Mailer>,
    pub translations: Translations,
    pub outbox: Outbox,
    /// Hàng đợi job của `auth`: mail báo địa chỉ cũ khi đổi email (`email_report.rs`).
    pub jobs: JobQueue,
    /// Link theo tên miền của khách (`kernel.public_url`).
    pub links: autoxide_kernel::tenancy::SiteLinks,
    /// Trang của giao diện, có `{token}`; `None`: mail chứa token.
    pub url: Option<String>,
    /// Trang báo "không phải tôi", có `{token}`; `None`: mail chứa token.
    pub report_url: Option<String>,
    /// Sổ database: tìm khách ghi trong token của link.
    pub tenants: TenantDirectory,
}

impl EmailVerifications {
    /// Gửi mail xác minh cho tài khoản vừa tạo. Hỏng thì chỉ ghi log: tài khoản đã tạo
    /// xong, người dùng xin gửi lại được (`send_current`).
    pub(crate) async fn after_signup(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user: &User,
        language: Language,
    ) {
        if let Err(error) = self.send(tenant, actor.into(), user, &user.email, language).await {
            tracing::warn!(user_id = %user.id, error = %error, "cannot send the verification mail");
        }
    }

    /// Báo chủ tài khoản `user` rằng có người vừa đăng ký bằng email của họ. Mỗi tài khoản nhiều
    /// nhất một mail mỗi `COOLDOWN_SECONDS` (không dùng được để spam). Hỏng thì chỉ ghi log.
    pub(crate) async fn notify_existing_registration(
        &self,
        tenant: &TenantContext,
        user: &User,
        language: Language,
    ) {
        let sent = async {
            let cooldown = std::time::Duration::from_secs(COOLDOWN_SECONDS.unsigned_abs());
            let throttle = autoxide_kernel::throttle::Throttle::new("auth", 1, cooldown)?;
            let key = format!("registration-notice:{}", user.id);
            if !throttle.hit(tenant, &key).await?.is_allowed() {
                return Ok(());
            }
            let language = self.users.mail_language(tenant, user.id, language).await?;
            let params = [("email", user.email.as_str())];
            let mail =
                REGISTRATION_EXISTING.mail(&user.email, &self.translations, language, &params);
            self.mailer.send(tenant, mail.to_user(user.id)).await
        };
        if let Err(error) = sent.await {
            tracing::warn!(user_id = %user.id, %error, "cannot send the registration notice");
        }
    }

    /// Gửi lại mail xác minh email hiện tại của người dùng `user_id`.
    pub(crate) async fn send_current(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        language: Language,
    ) -> Result<(), Error> {
        self.send_current_by(tenant, Actor::user(user_id), user_id, language).await
    }

    /// Như [`send_current`](Self::send_current), do `by` (vd người quản trị gửi lại thư cho
    /// một nhân viên) — bên gọi đã kiểm quyền.
    pub(crate) async fn send_current_by<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        user_id: Uuid,
        language: Language,
    ) -> Result<(), Error> {
        let user = self.account(tenant, user_id).await?;
        if user.email_verified_at.is_some() {
            return Err(already_verified());
        }
        // Tài khoản dịch vụ không có email (quản trị viên gửi lại thư theo ID, hay key của chính nó gọi).
        if user.service_account {
            return Err(user::not_a_person(user_id));
        }
        self.send(tenant, by.into(), &user, &user.email, language).await
    }

    /// Người dùng `user_id` xin đổi email sang `new_email`: kiểm mật khẩu hiện tại, rồi
    /// gửi mail xác minh tới địa chỉ mới. Email chỉ đổi khi địa chỉ mới được xác nhận.
    #[cfg(test)]
    pub(crate) async fn change_email(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        current_password: &str,
        new_email: &str,
        language: Language,
    ) -> Result<(), Error> {
        self.change_email_confirmed(tenant, user_id, current_password, None, new_email, language)
            .await
    }

    /// Như [`change_email`](Self::change_email), xác nhận bằng mật khẩu hay token xác nhận lại
    /// (`reauth_token`) — đúng một trong hai.
    pub(crate) async fn change_email_confirmed(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        current_password: &str,
        reauth_token: Option<&str>,
        new_email: &str,
        language: Language,
    ) -> Result<(), Error> {
        let email = autoxide_kernel::unstable::email::normalize(new_email);
        let confirm = crate::reauth::Confirm::from_request(current_password, reauth_token);
        let problems: Vec<FieldError> = user::check_email_field("new_email", new_email)
            .into_iter()
            .chain(confirm.as_ref().err().cloned())
            .collect();
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let confirm = confirm.map_err(|problem| Error::validation(vec![problem]))?;
        // Như bật yếu tố thứ hai đầu tiên: tài khoản bị role đòi MFA chưa bật MFA, email đã xác minh, đổi email cũng cần
        // token qua mail — không thì kẻ chỉ có mật khẩu đổi email sang hộp thư của chúng rồi qua được bước hộp thư.
        let user = confirm.check_mailbox_when_pending(&self.sessions, tenant, user_id).await?;
        if email == user.email && user.email_verified_at.is_some() {
            return Err(already_verified());
        }
        // Đếm theo người dùng (không theo địa chỉ): đổi sang nhiều địa chỉ khác nhau không lách được.
        let window = std::time::Duration::from_secs(CHANGE_WINDOW_SECONDS);
        let throttle =
            autoxide_kernel::throttle::Throttle::new("auth", CHANGES_PER_WINDOW, window)?;
        if let autoxide_kernel::throttle::Outcome::Limited { retry_after } =
            throttle.hit(tenant, &format!("email-change:{user_id}")).await?
        {
            return Err(Error::too_many_requests(
                "auth.email_change_throttled",
                "Too many email change requests for this account. Wait {seconds} seconds, then \
                 try again.",
            )
            .with_param("seconds", retry_after)
            .with_retry_after(retry_after));
        }
        // Địa chỉ đã có tài khoản khác: đi đúng đường như địa chỉ trống (token chờ, event, `pending_email`, huỷ được) để
        // câu trả lời và trạng thái sau đó không lộ địa chỉ nào có tài khoản; chỉ thư gửi đi khác — chủ địa chỉ nhận thư
        // báo, không có token. Token đó không bao giờ xác nhận được: `confirm` kiểm lại email trùng.
        let owner = if email == user.email {
            None
        } else {
            self.users.find_by_email_in(tenant, user.realm, &email).await?
        };
        if owner.is_some() {
            tracing::info!(user_id = %user_id, "email change to an address that has an account");
        }
        let by = Actor::user(user_id).into();
        self.send_to(tenant, by, &user, &email, language, owner.as_ref()).await
    }

    /// Email đang chờ xác minh sau khi `user` xin đổi (địa chỉ mới, hạn của link); `None` khi
    /// không có (token xác minh còn dùng được mà địa chỉ khác email hiện tại).
    pub(crate) async fn pending_change(
        &self,
        tenant: &TenantContext,
        user: &User,
    ) -> Result<Option<(String, Timestamp)>, Error> {
        let subject = user.id.to_string();
        let live = tokens().live(&tenant.db().read(), tenant, PURPOSE, &subject).await?;
        Ok(live.into_iter().find_map(|token| {
            let email = token.data.filter(|email| *email != user.email)?;
            Some((email, token.expires_at))
        }))
    }

    /// Huỷ yêu cầu đổi email của người dùng `user_id`: link đã gửi tới địa chỉ mới hết dùng được
    /// (cùng mọi link xác minh khác của tài khoản — xin lại được). Không có yêu cầu nào thì
    /// `auth.no_pending_email_change`.
    pub(crate) async fn cancel_change(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), Error> {
        let user = self.account(tenant, user_id).await?;
        let Some((email, _)) = self.pending_change(tenant, &user).await? else {
            return Err(no_pending_change());
        };
        let transaction = tenant.db().begin_write().await?;
        tokens().revoke(&transaction, tenant, PURPOSE, &user_id.to_string()).await?;
        let event = events::EmailChangeCancelled(Change::deleted(events::EmailAddress {
            email: email.clone(),
        }));
        let actor = Actor::user(user_id);
        self.outbox
            .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, "pending email change cancelled");
        Ok(())
    }

    /// Xác nhận email bằng `token` lấy từ mail. Trả khách của token và tài khoản sau khi xác
    /// minh. Email đổi thì xếp mail báo tới địa chỉ cũ (bằng `language`) trong cùng transaction.
    /// Khách lấy từ token (`request`: khách của request, nếu xác định được — xem
    /// `token::resolve`).
    ///
    /// `holder`: người gọi đã đăng nhập (nếu có). Mở link mà KHÔNG kèm phiên còn sống của chính tài khoản đó:
    /// - token đổi email: từ chối (`auth.verification_sign_in_required`), token còn nguyên — người xin đổi email đăng
    ///   nhập rồi mở lại link; người chỉ giữ hộp thư mới không gắn được địa chỉ của mình vào tài khoản người khác.
    /// - lần xác minh đầu của tài khoản: người giữ hộp thư NHẬN tài khoản (`pending_registration::claim_unverified_in`) —
    ///   mọi cửa vào đặt trước đó (mật khẩu, phiên, passkey, API key, liên kết ngoài) bị gỡ, và một mail đặt lại mật khẩu
    ///   được xếp gửi tới email này. Chủ thật mở link trên máy đã đăng nhập thì không mất gì. Passkey không gỡ được (yếu
    ///   tố thứ hai duy nhất của role đòi MFA), hay khách chỉ cho vào qua nhà cung cấp mà tài khoản đang liên kết: từ
    ///   chối như trên.
    pub(crate) async fn confirm(
        &self,
        request: Option<&TenantContext>,
        token: &str,
        language: Language,
        holder: Option<&autoxide_kernel::access::Principal>,
    ) -> Result<(TenantContext, User), Error> {
        let Some((tenant, raw)) = crate::token::resolve(&self.tenants, request, token).await?
        else {
            return Err(invalid_token().with_reason(TokenRejection::Unknown.as_str()));
        };
        let holder = holder.filter(|principal| {
            principal.tenant_id() == tenant.id() && principal.viewer().is_none()
        });
        let user = self.confirm_in(&tenant, raw, language, holder).await?;
        Ok((tenant, user))
    }

    async fn confirm_in(
        &self,
        tenant: &TenantContext,
        token: &str,
        language: Language,
        holder: Option<&autoxide_kernel::access::Principal>,
    ) -> Result<User, Error> {
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng TRƯỚC dòng token (thứ tự khoá chung: đổi mật khẩu, khoá tài khoản khoá người dùng rồi
        // mới thu hồi token của họ — khoá ngược thì hai bên chờ nhau trên Postgres). Xem token (không khoá) để biết ai.
        let peeked = tokens().peek(&transaction, tenant, PURPOSE, token).await?;
        if let Some(user_id) = peeked.and_then(|token| token.subject.parse::<Uuid>().ok()) {
            crate::user::lock_row_in(&transaction, user_id).await?;
        }
        let consumed = tokens().consume(&transaction, tenant, PURPOSE, token).await?;
        let found = consumed
            .and_then(|consumed| Some((consumed.subject.parse::<Uuid>().ok()?, consumed.data?)));
        let Some((user_id, email)) = found else {
            let why = tokens().rejection(&transaction, tenant, PURPOSE, token).await?;
            transaction.rollback().await?;
            return Err(invalid_token().with_reason(why.as_str()));
        };
        // Người mở link có phiên còn sống của CHÍNH tài khoản này không (đọc dưới khoá dòng người dùng).
        let proven = match holder.filter(|principal| principal.user_id() == user_id) {
            Some(principal) => crate::session::session_live_in(&transaction, principal).await?,
            None => false,
        };
        let current = transaction
            .find::<crate::user::entity::UserRow>()
            .filter(crate::user::entity::UserRow::ID.eq(user_id))
            .one()
            .await?
            .ok_or_else(|| user::user_not_found(user_id))?;
        if current.email != email && !proven {
            transaction.rollback().await?;
            return Err(sign_in_required());
        }
        // Khách chỉ cho đăng nhập qua nhà cung cấp mà tài khoản đang vào được bằng nó, hay là người cấu hình nó: gỡ thì không
        // còn đường nào vào (không có thư đặt mật khẩu). Người đang dùng nó đăng nhập rồi mở lại link.
        if !proven && current.email_verified_at.is_none() {
            let account = User::from(current.clone());
            if self.users.tenant_policy().sso_only_for(tenant, &account).await?
                && crate::oidc::identity::needed_for_sso(&transaction, user_id).await?
            {
                transaction.rollback().await?;
                return Err(sign_in_required());
            }
        }
        let claim = if proven {
            Claim::Unchanged
        } else {
            claim_unverified_in(&self.users, tenant, &transaction, user_id, None).await?
        };
        if claim == Claim::PasskeyOnly {
            transaction.rollback().await?;
            return Err(sign_in_required());
        }
        let claimed = claim == Claim::Claimed;
        if claimed {
            // Mọi cửa vào cũ đã gỡ: gửi link đặt mật khẩu tới hộp thư vừa chứng minh.
            let job = crate::reset::ResetJob {
                email: email.clone(),
                realm: crate::user::entity::realm_of(&current.realm),
                language: language.tag().to_owned(),
            };
            let options = autoxide_kernel::job::EnqueueOptions::default();
            self.jobs.enqueue(&transaction, tenant, &job, options).await?;
        }
        let old = self.users.apply_verified_email(&transaction, user_id, &email, now).await?;
        // Token khác của người này (mail cũ hơn, hay cho địa chỉ khác) hết dùng được.
        // Mọi token xác minh khác của người này hết hiệu lực.
        tokens().revoke(&transaction, tenant, PURPOSE, &user_id.to_string()).await?;
        // Email đổi: mail đặt lại mật khẩu và link đăng nhập đã gửi tới địa chỉ cũ hết dùng được.
        if old != email {
            tokens().revoke(&transaction, tenant, "password_reset", &user_id.to_string()).await?;
            tokens().revoke(&transaction, tenant, "login_link", &user_id.to_string()).await?;
            let job = EmailChangedJob {
                user_id,
                old_email: old.clone(),
                new_email: email.clone(),
                changed_at: now,
                language: language.tag().to_owned(),
            };
            self.enqueue_email_changed(tenant, &transaction, &job).await?;
        }
        let before = (old != email).then(|| events::EmailAddress { email: old.clone() });
        let after = events::EmailAddress { email: email.clone() };
        let event = events::EmailVerified(Change::new(before, Some(after)));
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, Actor::user(user_id), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, changed = old != email, claimed, "email verified");
        self.account(tenant, user_id).await
    }

    /// Tài khoản `user_id`, bản vừa commit: dẫn tới một lần ghi, hay vừa ghi xong.
    async fn account(&self, tenant: &TenantContext, user_id: Uuid) -> Result<User, Error> {
        let found = self.users.get_latest(tenant, user_id).await?;
        found.ok_or_else(|| user::user_not_found(user_id))
    }

    /// Tạo token cho (`user`, `email`) và gửi mail tới `email`. Vừa gửi cho địa chỉ đó
    /// chưa quá [`COOLDOWN_SECONDS`] thì thôi.
    async fn send(
        &self,
        tenant: &TenantContext,
        by: By<'_>,
        user: &User,
        email: &str,
        language: Language,
    ) -> Result<(), Error> {
        self.send_to(tenant, by, user, email, language, None).await
    }

    /// Như [`send`](Self::send); `owner`: tài khoản khác đang giữ `email` — token vẫn được cấp như thường (không
    /// dùng được), nhưng thư tới `email` là thư báo cho chủ địa chỉ, không chứa token.
    async fn send_to(
        &self,
        tenant: &TenantContext,
        by: By<'_>,
        user: &User,
        email: &str,
        language: Language,
        owner: Option<&User>,
    ) -> Result<(), Error> {
        // Thư báo cho chủ địa chỉ: nhiều nhất một thư mỗi `COOLDOWN_SECONDS` cho một tài khoản, dù nhiều người xin.
        // Đếm trước transaction ghi (bảng hạn mức ghi bằng kết nối riêng); quá trần thì vẫn cấp token như thường, chỉ bỏ
        // thư — câu trả lời không đổi.
        let mut notify = owner;
        if let Some(found) = owner {
            let cooldown = std::time::Duration::from_secs(COOLDOWN_SECONDS.unsigned_abs());
            let throttle = autoxide_kernel::throttle::Throttle::new("auth", 1, cooldown)?;
            let key = format!("email-change-notice:{}", found.id);
            if !throttle.hit(tenant, &key).await?.is_allowed() {
                notify = None;
            }
        }
        let now = Timestamp::now();
        let subject = user.id.to_string();
        let since = now - Duration::from_secs(COOLDOWN_SECONDS);
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, user.id).await?;
        // Thư của tài khoản tự đăng ký chưa xác minh đi bằng ngân sách thư THƯỜNG: ai cũng tạo được hàng loạt tài khoản như
        // vậy, không được lấn ngân sách riêng của thư tài khoản (đặt lại mật khẩu, link đăng nhập của người đang dùng).
        let account = !crate::pending_registration::is_pending_in(&transaction, user.id).await?;
        let recent = tokens().recent(&transaction, tenant, PURPOSE, &subject, since).await?;
        if recent.iter().any(|token| token.data.as_deref() == Some(email)) {
            transaction.commit().await?;
            return Ok(());
        }
        let ttl = Duration::from_hours(TOKEN_HOURS);
        let raw =
            tokens().issue(&transaction, tenant, PURPOSE, &subject, Some(email), ttl).await?.token;
        // Token trong mail mang khách: link mở trên tên miền chính vẫn tìm được khách.
        let token = link_token(tenant, &raw);
        let event = events::EmailVerificationRequested(Change::created(events::EmailAddress {
            email: email.to_owned(),
        }));
        self.outbox
            .record(&transaction, tenant, by.actor(), events::user_subject(user.id), &event)
            .await?;
        transaction.commit().await?;

        if owner.is_some() && notify.is_none() {
            return Ok(());
        }
        if let Some(owner) = notify {
            let language = self.users.mail_language(tenant, owner.id, language).await?;
            let params = [("email", email)];
            let mail = EMAIL_CHANGE_EXISTING.mail(email, &self.translations, language, &params);
            return self.mailer.send(tenant, mail.to_user(owner.id)).await;
        }
        let hours = TOKEN_HOURS.to_string();
        let page =
            self.links.link(tenant, &crate::links::EMAIL_VERIFICATION, self.url.as_deref()).await?;
        let mail = match &page {
            Some(url) => {
                let link = url.replace("{token}", &token);
                let params = [("email", email), ("hours", &hours), ("link", &link)];
                VERIFY_LINK.mail(email, &self.translations, language, &params)
            }
            None => {
                let params = [("email", email), ("hours", &hours), ("token", &token)];
                VERIFY_CODE.mail(email, &self.translations, language, &params)
            }
        };
        let mail = if account { mail.account() } else { mail };
        self.mailer.send(tenant, mail.to_user(user.id)).await
    }
}

fn invalid_token() -> Error {
    Error::bad_request(
        "auth.invalid_verification_token",
        "This verification link is unknown, expired or already used. Ask for a new verification mail.",
    )
}

fn sign_in_required() -> Error {
    Error::forbidden(
        "auth.verification_sign_in_required",
        "Sign in to the account this link is for, then open the link again.",
    )
}

fn no_pending_change() -> Error {
    Error::not_found(
        "auth.no_pending_email_change",
        "There is no email change waiting to be confirmed.",
    )
}

fn already_verified() -> Error {
    Error::conflict("auth.email_already_verified", "This email address is already verified.")
}

#[cfg(test)]
mod tests;
