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

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{MailTemplate, Mailer};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::tenancy::link_token;
use autoxide_kernel::unstable::tokens::{OneTimeTokens, TokenRejection};
use uuid::Uuid;

use crate::api::User;
use crate::email_report::EmailChangedJob;
use crate::events;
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
     hours:\n\n{link}\n\nIf you did not ask for this, ignore this mail.",
);

const VERIFY_CODE: MailTemplate = MailTemplate::new(
    "auth.mail.verify_email_code",
    "Confirm your email address",
    "Confirm that {email} is your email address with this verification token within {hours} \
     hours (`POST /api/v1/auth/email-verification/confirm`):\n\n{token}\n\nIf you did not ask \
     for this, ignore this mail.",
);

/// Tài khoản tự đăng ký mà người đăng ký chưa chứng minh giữ hộp thư (`auth_pending_registration`): còn dòng này thì
/// email chưa được chủ hộp thư xác nhận cho chính người đặt mật khẩu. Xoá khi email được xác minh (hay tài khoản bị xoá).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_pending_registration", scope = tenant)]
pub(crate) struct PendingRegistrationRow {
    #[record(primary_key)]
    pub user_id: Uuid,
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub created_at: Timestamp,
}

/// Ghi dấu "tự đăng ký, chưa xác minh" cho `user_id` trong `transaction` (cùng transaction tạo tài khoản).
pub(crate) async fn mark_pending_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    let row = PendingRegistrationRow {
        user_id,
        tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
        created_at: now(),
    };
    transaction.insert(row).exec().await?;
    Ok(())
}

/// `user_id` là tài khoản tự đăng ký mà email CHƯA được xác minh (đọc trong `transaction`).
pub(crate) async fn is_pending_in(transaction: &TenantTx, user_id: Uuid) -> Result<bool, Error> {
    use crate::user::entity::UserRow;
    let marked = transaction
        .find::<PendingRegistrationRow>()
        .filter(PendingRegistrationRow::USER_ID.eq(user_id))
        .exists()
        .await?;
    if !marked {
        return Ok(false);
    }
    let unverified = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::EMAIL_VERIFIED_AT.is_null())
        .exists()
        .await?;
    Ok(unverified)
}

/// Bỏ dấu "tự đăng ký, chưa xác minh" của `user_id` (email vừa được xác minh).
pub(crate) async fn clear_pending_in(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction
        .delete::<PendingRegistrationRow>()
        .filter(PendingRegistrationRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    Ok(())
}

/// Người vừa chứng minh giữ hộp thư (link đăng nhập, mail đặt lại mật khẩu) với tài khoản tự đăng ký chưa xác minh
/// `user_id`: nhận tài khoản trong `transaction` (dòng người dùng đã khoá) — gỡ MỌI cửa vào người đăng ký đặt (mật khẩu,
/// phiên, TOTP, passkey, API key, liên kết ngoài, token đang chờ), đánh dấu email đã xác minh, bỏ dấu chờ. `false`:
/// không phải tài khoản như vậy, không đổi gì.
pub(crate) async fn claim_pending_in(
    users: &UserService,
    tenant: &TenantContext,
    transaction: &TenantTx,
    user_id: Uuid,
) -> Result<bool, Error> {
    use crate::user::entity::UserRow;
    if !is_pending_in(transaction, user_id).await? {
        return Ok(false);
    }
    users.lock_out_in(tenant, transaction, Actor::user(user_id), user_id).await?;
    let now = now();
    transaction
        .update::<UserRow>()
        .set(UserRow::EMAIL_VERIFIED_AT, Some(now))
        .set(UserRow::UPDATED_AT, now)
        .filter(UserRow::ID.eq(user_id))
        .exec()
        .await?;
    clear_pending_in(transaction, user_id).await?;
    tracing::info!(%user_id, "self-registered account claimed by its email owner");
    Ok(true)
}

/// Lỗi khi tài khoản tự đăng ký chưa xác minh email xin thêm một cửa vào bền (TOTP, passkey, liên kết đăng nhập ngoài).
pub(crate) fn verify_email_first() -> Error {
    Error::forbidden(
        "auth.email_verification_required",
        "Confirm your email address first (the link in the verification mail; ask for a new one with \
         `POST /api/v1/auth/me/email/verification`), then try again.",
    )
}

pub(crate) struct EmailVerifications {
    pub users: Arc<UserService>,
    pub sessions: Arc<SessionService>,
    pub mailer: Arc<dyn Mailer>,
    pub translations: Translations,
    pub outbox: Outbox,
    /// Hàng đợi job của `auth`: mail báo địa chỉ cũ khi đổi email (`email_report.rs`).
    pub jobs: JobQueue,
    /// Link theo tên miền của khách (`kernel.public_url`).
    pub links: autoxide_kernel::unstable::tenancy::SiteLinks,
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
        if let Err(error) = self.send(tenant, actor, user, &user.email, language).await {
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
            let throttle = autoxide_kernel::unstable::throttle::Throttle::new("auth", 1, cooldown)?;
            let key = format!("registration-notice:{}", user.id);
            if !throttle.hit(tenant, &key).await?.is_allowed() {
                return Ok(());
            }
            let language = self.users.mail_language(tenant, user.id, language).await?;
            let params = [("email", user.email.as_str())];
            let mail =
                REGISTRATION_EXISTING.mail(&user.email, &self.translations, language, &params);
            self.mailer.send(tenant, mail).await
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

    /// Như [`send_current`](Self::send_current), do `actor` (vd người quản trị gửi lại thư cho
    /// một nhân viên) — bên gọi đã kiểm quyền.
    pub(crate) async fn send_current_by(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        language: Language,
    ) -> Result<(), Error> {
        let user =
            self.users.get(tenant, user_id).await?.ok_or_else(|| user::user_not_found(user_id))?;
        if user.email_verified_at.is_some() {
            return Err(already_verified());
        }
        // Tài khoản chỉ có số điện thoại: chưa có email để xác minh.
        if user.email.is_empty() {
            return Err(Error::validation(vec![FieldError::new(
                "email",
                "missing",
                "this account has no email yet; add one first",
            )]));
        }
        self.send(tenant, actor, &user, &user.email, language).await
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
        let problems: Vec<FieldError> = user::check_email_field("new_email", &email)
            .into_iter()
            .chain(confirm.as_ref().err().cloned())
            .collect();
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let confirm = confirm.map_err(|problem| Error::validation(vec![problem]))?;
        let (user, _) = confirm.check(&self.sessions, tenant, user_id).await?;
        if email == user.email && user.email_verified_at.is_some() {
            return Err(already_verified());
        }
        // Đếm theo người dùng (không theo địa chỉ): đổi sang nhiều địa chỉ khác nhau không lách được.
        let window = std::time::Duration::from_secs(CHANGE_WINDOW_SECONDS);
        let throttle =
            autoxide_kernel::unstable::throttle::Throttle::new("auth", CHANGES_PER_WINDOW, window)?;
        if let autoxide_kernel::unstable::throttle::Outcome::Limited { retry_after } =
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
        self.send_to(tenant, Actor::user(user_id), &user, &email, language, owner.as_ref()).await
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
        let user =
            self.users.get(tenant, user_id).await?.ok_or_else(|| user::user_not_found(user_id))?;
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
    /// - lần xác minh đầu của tài khoản tự đăng ký: người giữ hộp thư NHẬN tài khoản — mọi cửa vào đặt trước đó (mật
    ///   khẩu, phiên, TOTP, passkey, API key, liên kết ngoài) bị gỡ, và một mail đặt lại mật khẩu được xếp gửi tới
    ///   email này. Người đăng ký thật mở link trên máy đã đăng nhập thì không mất gì.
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
        let now = now();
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
        let claimed = !proven && is_pending_in(&transaction, user_id).await?;
        if claimed {
            // Người giữ hộp thư nhận tài khoản: gỡ mọi cửa vào do người đăng ký đặt (có thể là người khác), rồi gửi link
            // đặt mật khẩu tới hộp thư vừa chứng minh.
            self.users.lock_out_in(tenant, &transaction, Actor::user(user_id), user_id).await?;
            let job = crate::reset::ResetJob {
                email: email.clone(),
                realm: crate::user::entity::realm_of(&current.realm),
                language: language.tag().to_owned(),
            };
            let options = autoxide_kernel::job::EnqueueOptions::default();
            self.jobs.enqueue(&transaction, tenant, &job, options).await?;
        }
        clear_pending_in(&transaction, user_id).await?;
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
        self.users.get(tenant, user_id).await?.ok_or_else(|| user::user_not_found(user_id))
    }

    /// Tạo token cho (`user`, `email`) và gửi mail tới `email`. Vừa gửi cho địa chỉ đó
    /// chưa quá [`COOLDOWN_SECONDS`] thì thôi.
    async fn send(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user: &User,
        email: &str,
        language: Language,
    ) -> Result<(), Error> {
        self.send_to(tenant, actor, user, email, language, None).await
    }

    /// Như [`send`](Self::send); `owner`: tài khoản khác đang giữ `email` — token vẫn được cấp như thường (không
    /// dùng được), nhưng thư tới `email` là thư báo cho chủ địa chỉ, không chứa token.
    async fn send_to(
        &self,
        tenant: &TenantContext,
        actor: Actor,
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
            let throttle = autoxide_kernel::unstable::throttle::Throttle::new("auth", 1, cooldown)?;
            let key = format!("email-change-notice:{}", found.id);
            if !throttle.hit(tenant, &key).await?.is_allowed() {
                notify = None;
            }
        }
        let now = now();
        let subject = user.id.to_string();
        let since = now - Duration::from_secs(COOLDOWN_SECONDS);
        let transaction = tenant.db().begin_write().await?;
        // Thư của tài khoản tự đăng ký chưa xác minh đi bằng ngân sách thư THƯỜNG: ai cũng tạo được hàng loạt tài khoản như
        // vậy, không được lấn ngân sách riêng của thư tài khoản (đặt lại mật khẩu, link đăng nhập của người đang dùng).
        let account = !is_pending_in(&transaction, user.id).await?;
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
            .record(&transaction, tenant, actor, events::user_subject(user.id), &event)
            .await?;
        transaction.commit().await?;

        if owner.is_some() && notify.is_none() {
            return Ok(());
        }
        if let Some(owner) = notify {
            let language = self.users.mail_language(tenant, owner.id, language).await?;
            let params = [("email", email)];
            let mail = EMAIL_CHANGE_EXISTING.mail(email, &self.translations, language, &params);
            return self.mailer.send(tenant, mail).await;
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
        self.mailer.send(tenant, mail).await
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
        "This link confirms a new email address for an account: sign in to that account, then open the link again.",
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

fn now() -> Timestamp {
    Timestamp::now()
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_testkit::TestDatabase;

    use crate::testing::Services;
    use crate::user::NewUser;

    const PASSWORD: &str = "correct horse battery staple";

    async fn setup(test: &TestDatabase) -> (Services, User) {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let ada = NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let ada = services.users.create(&tenant, Actor::system(), ada).await.unwrap();
        (services, ada)
    }

    /// Người nhận và token của mail cuối cùng.
    fn last_mail(services: &Services) -> (String, String) {
        let sent = services.mails.sent();
        let mail = sent.last().unwrap();
        let token = mail
            .text
            .split_whitespace()
            .find(|word| {
                word.len() == 43
                    && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .unwrap()
            .to_owned();
        (mail.to.clone(), token)
    }

    fn sent(services: &Services) -> usize {
        services.mails.sent().len()
    }

    /// Cho thời gian trôi qua: lượt chặn gửi dồn hết, token gần hết hạn hơn.
    async fn time_passes(services: &Services, hours: i64) {
        crate::testing::set_token_times(
            &services.database,
            now() - Duration::from_mins(2),
            Some(now() + Duration::from_hours(24 - hours)),
        )
        .await;
    }

    #[tokio::test]
    async fn tai_khoan_moi_xac_minh_bang_token_trong_mail() {
        TestDatabase::run(async |test| {
            let (services, ada) = setup(test).await;
            let tenant = services.tenant.clone();
            let verifications = &services.verifications;
            assert!(ada.email_verified_at.is_none());

            verifications.after_signup(&tenant, Actor::system(), &ada, Language::Vi).await;
            let (to, token) = last_mail(&services);
            assert_eq!(to, "ada@example.com");
            assert_eq!(services.mails.sent()[0].subject, "Xác nhận địa chỉ email");
            // Xin gửi lại ngay: không thêm mail.
            verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
            assert_eq!(sent(&services), 1);

            let (_, verified) =
                verifications.confirm(Some(&tenant), &token, Language::En, None).await.unwrap();
            assert_eq!(verified.email, "ada@example.com");
            assert!(verified.email_verified_at.is_some());
            let again =
                verifications.confirm(Some(&tenant), &token, Language::En, None).await.unwrap_err();
            assert_eq!(again.code(), "auth.invalid_verification_token");
            // Giao diện nói được "link đã dùng rồi" thay vì "link sai".
            assert_eq!(again.reason(), Some("used"));
            let done = verifications.send_current(&tenant, ada.id, Language::En).await.unwrap_err();
            assert_eq!(done.code(), "auth.email_already_verified");
            let unknown =
                verifications.confirm(Some(&tenant), "nope", Language::En, None).await.unwrap_err();
            assert_eq!(unknown.code(), "auth.invalid_verification_token");
            assert_eq!(unknown.reason(), Some("unknown"));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn token_het_han_khong_dung_duoc() {
        TestDatabase::run(async |test| {
            let (services, ada) = setup(test).await;
            let tenant = services.tenant.clone();
            services.verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
            let (_, token) = last_mail(&services);

            time_passes(&services, 25).await;

            let expired = services
                .verifications
                .confirm(Some(&tenant), &token, Language::En, None)
                .await
                .unwrap_err();
            assert_eq!(expired.code(), "auth.invalid_verification_token");
            assert_eq!(expired.reason(), Some("expired"));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn doi_email_chi_xay_ra_khi_dia_chi_moi_duoc_xac_nhan() {
        TestDatabase::run(async |test| {
            let (services, ada) = setup(test).await;
            let tenant = services.tenant.clone();
            let bob = NewUser {
                email: "bob@example.com".to_owned(),
                name: "Bob".to_owned(),
                password: None,
            };
            services.users.create(&tenant, Actor::system(), bob).await.unwrap();
            let verifications = &services.verifications;
            verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
            let (_, old_token) = last_mail(&services);

            let change = |password: &'static str, email: &'static str| {
                verifications.change_email(&tenant, ada.id, password, email, Language::En)
            };
            assert_eq!(
                change("wrong", "ada@new.example").await.unwrap_err().code(),
                "auth.wrong_password"
            );
            assert_eq!(
                change(PASSWORD, "not an email").await.unwrap_err().code(),
                "validation_failed"
            );
            // Địa chỉ đã có tài khoản: trả lời như địa chỉ trống (không lộ), chủ địa chỉ nhận mail báo không token.
            let sent = services.mails.sent().len();
            change(PASSWORD, "BOB@example.com").await.unwrap();
            let mails = services.mails.sent();
            assert_eq!(mails.len(), sent + 1);
            let notice = mails.last().unwrap();
            assert_eq!(notice.to, "bob@example.com");
            assert!(notice.text.contains("another account"), "{}", notice.text);
            assert!(!notice.text.contains("ada@"), "{}", notice.text);
            // Trạng thái sau đó như với địa chỉ trống: có thay đổi đang chờ.
            let waiting = services.users.get(&tenant, ada.id).await.unwrap().unwrap();
            let pending = verifications.pending_change(&tenant, &waiting).await.unwrap();
            assert_eq!(pending.map(|(email, _)| email).as_deref(), Some("bob@example.com"));
            change(PASSWORD, " Ada@New.example ").await.unwrap();
            let (to, token) = last_mail(&services);
            assert_eq!(to, "ada@new.example");
            // Chưa xác nhận: email cũ vẫn dùng.
            let before = services.users.get(&tenant, ada.id).await.unwrap().unwrap();
            assert_eq!(before.email, "ada@example.com");

            let holder = crate::testing::signed_in(&services, ada.id).await;
            let (_, changed) = verifications
                .confirm(Some(&tenant), &token, Language::En, Some(&holder))
                .await
                .unwrap();
            assert_eq!(changed.email, "ada@new.example");
            assert!(changed.email_verified_at.is_some());
            services.sessions.login(&tenant, "ada@new.example", PASSWORD, None).await.unwrap();
            assert!(
                services.sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.is_err()
            );
            // Token cũ (cho địa chỉ cũ) hết dùng được: không quay email về được.
            let stale = verifications
                .confirm(Some(&tenant), &old_token, Language::En, None)
                .await
                .unwrap_err();
            assert_eq!(stale.code(), "auth.invalid_verification_token");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn doi_email_gioi_han_theo_nguoi_dung() {
        TestDatabase::run(async |test| {
            let (services, ada) = setup(test).await;
            let tenant = services.tenant.clone();
            let verifications = &services.verifications;
            // Mỗi lần một địa chỉ khác (giãn cách theo địa chỉ không chặn): tới trần thì 429.
            for index in 0..CHANGES_PER_WINDOW {
                let email = format!("ada{index}@new.example");
                verifications
                    .change_email(&tenant, ada.id, PASSWORD, &email, Language::En)
                    .await
                    .unwrap();
            }
            let refused = verifications
                .change_email(&tenant, ada.id, PASSWORD, "ada-last@new.example", Language::En)
                .await
                .unwrap_err();
            assert_eq!(refused.code(), "auth.email_change_throttled");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn email_bi_nguoi_khac_lay_trong_luc_cho_thi_khong_doi() {
        TestDatabase::run(async |test| {
            let (services, ada) = setup(test).await;
            let tenant = services.tenant.clone();
            let verifications = &services.verifications;
            verifications
                .change_email(&tenant, ada.id, PASSWORD, "shared@example.com", Language::En)
                .await
                .unwrap();
            let (_, token) = last_mail(&services);
            let carol = NewUser {
                email: "shared@example.com".to_owned(),
                name: "Carol".to_owned(),
                password: None,
            };
            services.users.create(&tenant, Actor::system(), carol).await.unwrap();

            let holder = crate::testing::signed_in(&services, ada.id).await;
            let taken = verifications
                .confirm(Some(&tenant), &token, Language::En, Some(&holder))
                .await
                .unwrap_err();

            assert_eq!(taken.code(), "auth.email_taken");
            let ada = services.users.get(&tenant, ada.id).await.unwrap().unwrap();
            assert_eq!((ada.email.as_str(), ada.email_verified_at), ("ada@example.com", None));
        })
        .await
        .unwrap();
    }

    /// Nhiều request cùng xác nhận một token: đúng một bên được — trên cả hai database.
    #[tokio::test]
    async fn xac_nhan_dong_thoi_chi_mot_ben_duoc() {
        TestDatabase::run(async |test| {
            let (services, ada) = setup(test).await;
            let tenant = services.tenant.clone();
            services.verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
            let (_, token) = last_mail(&services);

            let attempts: Vec<_> = (0..5)
                .map(|_| {
                    let verifications = services.verifications.clone();
                    let token = token.clone();
                    let tenant = tenant.clone();
                    tokio::spawn(async move {
                        verifications.confirm(Some(&tenant), &token, Language::En, None).await
                    })
                })
                .collect();
            let mut succeeded = 0;
            for attempt in attempts {
                if attempt.await.unwrap().is_ok() {
                    succeeded += 1;
                }
            }

            assert_eq!(succeeded, 1);
        })
        .await
        .unwrap();
    }
}
