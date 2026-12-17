//! Service của phiên đăng nhập.
//!
//! Đăng nhập cấp hai token:
//!
//! - **access token** (JWT, sống ngắn, mặc định 15 phút): gửi kèm mọi request; máy
//!   chủ kiểm chữ ký, không hỏi database;
//! - **refresh token** (chuỗi ngẫu nhiên, sống dài, mặc định 30 ngày): chỉ dùng để
//!   đổi lấy cặp token mới. Database lưu bản băm của nó.
//!
//! **Xoay vòng (rotation):** mỗi refresh token chỉ đổi được MỘT lần; lần đổi đó cấp
//! refresh token mới cùng "họ" (family). **Phát hiện dùng lại (reuse detection):**
//! một refresh token đã đổi rồi mà bị gửi lại nghĩa là có hai bên giữ nó — người
//! dùng và kẻ đã đánh cắp. Không biết bên nào là thật, nên thu hồi cả họ: cả hai
//! đều phải đăng nhập lại.
//!
//! **Khách của token:** access token mang claim `tid` (xem `token.rs`); refresh token
//! và `mfa_token` mang khách theo `autoxide_kernel::unstable::tenancy::link_token` (khách mặc định giữ dạng
//! cũ, khách khác `t<ID khách>.<phần thô>`) — đổi, đăng xuất, nhập mã MFA chạy được trên tên miền
//! chính không header: khách lấy từ chính token ([`token::resolve`]). Database chỉ giữ bản băm
//! của phần thô.

use autoxide_kernel::access::Realm;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use uuid::Uuid;

use super::entity::RefreshTokenRow;
use crate::api::User;
use crate::token::{self, AccessTokens};
use crate::user::{PasswordOwner, UserService};

use super::throttle::{account_key, throttle_key};
use super::{LoginThrottle, challenge};
use crate::events;
use crate::mfa::MfaService;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::tenancy::link_token;

mod devices;
mod failures;
mod issue;
mod proof;
mod refresh;
use devices::*;
pub(crate) use issue::acr;
use issue::{SessionDetails, new_refresh_token};
use proof::{Proof, lock_active_user, lock_user};
pub(crate) use proof::{lock_grant, session_live_in, session_not_ended};

/// Mã lỗi khi sai email hoặc mật khẩu (tạo ở `user::service`).
const INVALID_CREDENTIALS: &str = "auth.invalid_credentials";

/// Cặp token trả cho client sau khi đăng nhập hoặc đổi token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tokens {
    pub access_token: String,
    /// Số giây access token còn sống.
    pub expires_in: u64,
    pub refresh_token: String,
    pub refresh_token_expires_at: Timestamp,
    /// Phiên mà cặp token này thuộc về (họ refresh token): client giữ lại để nhận ra
    /// phiên của chính mình trong danh sách phiên.
    pub session_id: Uuid,
}

/// Một phiên đăng nhập còn hiệu lực: một họ refresh token, nhìn từ phía người dùng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Session {
    pub id: Uuid,
    pub user_agent: Option<String>,
    /// Cách mở phiên; `None` với phiên cũ.
    pub sign_in_method: Option<String>,
    /// Quốc gia gần đúng, khi biết.
    pub country: Option<String>,
    pub started_at: Timestamp,
    /// Lần cấp token gần nhất (đăng nhập hoặc refresh).
    pub last_active_at: Timestamp,
    pub expires_at: Timestamp,
}

impl From<RefreshTokenRow> for Session {
    fn from(row: RefreshTokenRow) -> Self {
        Session {
            id: row.family_id,
            user_agent: row.user_agent,
            sign_in_method: row.sign_in_method,
            country: row.country,
            started_at: row.session_started_at.unwrap_or(row.created_at),
            last_active_at: row.created_at,
            expires_at: row.expires_at,
        }
    }
}

/// Độ dài tối đa của `User-Agent` được lưu (khớp cột của m0015).
const USER_AGENT_MAX_CHARS: usize = 255;

pub(crate) struct SessionService {
    users: Arc<UserService>,
    access_tokens: AccessTokens,
    refresh_token_ttl: Duration,
    /// Hạn tuyệt đối của phiên tính từ lần đăng nhập mở phiên (`AUTOXIDE_AUTH_SESSION_MAX_DAYS`).
    session_max: Duration,
    throttle: LoginThrottle,
    mfa: Arc<MfaService>,
    outbox: Outbox,
    /// Sổ database: tìm khách ghi trong refresh token / `mfa_token`.
    tenants: TenantDirectory,
    /// Thời hạn phiên theo khách (`auth.session_idle_minutes`, chỉ ngắn hơn `refresh_token_ttl`).
    policy: crate::policy::TenantPolicy,
}

/// Kết quả của bước nhập mật khẩu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoginOutcome {
    /// Đăng nhập xong.
    Tokens(Tokens),
    /// Cần mã MFA: gửi `mfa_token` cùng mã tới `complete_mfa` trong `expires_in` giây.
    MfaRequired { mfa_token: String, expires_in: u64 },
}

/// Hash mật khẩu đang lưu (bản mới nhất) của tài khoản `realm` có email `email`; `None` khi không có tài khoản hay mật
/// khẩu (email rỗng không phải khoá của tài khoản nào).
async fn current_account(
    tenant: &TenantContext,
    realm: Realm,
    email: &str,
) -> Result<Option<(Uuid, Option<String>)>, Error> {
    use crate::user::entity::{UserRow, realm_str};
    let email = autoxide_kernel::unstable::email::normalize(email);
    if email.is_empty() {
        return Ok(None);
    }
    let row = tenant
        .db()
        .read_latest()
        .find::<UserRow>()
        .filter(UserRow::REALM.eq(realm_str(realm).to_owned()))
        .filter(UserRow::EMAIL.eq(email))
        .one()
        .await?;
    Ok(row.map(|row| (row.id, row.password_hash)))
}

/// 403 khi khách chỉ cho nhân sự đăng nhập qua nhà cung cấp danh tính (`auth.sso_only`).
pub(crate) fn sso_required() -> Error {
    Error::forbidden(
        "auth.sso_required",
        "This organization signs its staff in only through its sign-in provider. Use the \"sign in with\" button \
         of your organization (`GET /api/v1/auth/oidc/providers`).",
    )
}

#[cfg(test)]
impl LoginOutcome {
    /// Cặp token, cho test của tài khoản chưa bật MFA.
    pub(crate) fn tokens(self) -> Tokens {
        match self {
            LoginOutcome::Tokens(tokens) => tokens,
            LoginOutcome::MfaRequired { .. } => panic!("expected tokens, got an MFA challenge"),
        }
    }
}

impl SessionService {
    pub(crate) fn new(
        users: Arc<UserService>,
        access_tokens: AccessTokens,
        refresh_token_ttl: std::time::Duration,
        throttle: LoginThrottle,
        mfa: Arc<MfaService>,
        outbox: Outbox,
        tenants: TenantDirectory,
    ) -> Result<Self, Error> {
        let refresh_token_ttl = Duration::from_std(refresh_token_ttl);
        Ok(SessionService {
            users,
            access_tokens,
            refresh_token_ttl,
            session_max: Duration::from_days(crate::config::SESSION_MAX_DAYS_DEFAULT),
            throttle,
            mfa,
            outbox,
            tenants,
            policy: crate::policy::TenantPolicy::default(),
        })
    }

    /// Hạn tuyệt đối của phiên theo cấu hình máy chủ (`AUTOXIDE_AUTH_SESSION_MAX_DAYS`); chưa gọi thì mặc định 30 ngày.
    pub(crate) fn with_session_max(mut self, session_max: std::time::Duration) -> Self {
        self.session_max = Duration::from_std(session_max);
        self
    }

    /// Thời hạn phiên theo khách.
    pub(crate) fn with_policy(mut self, policy: crate::policy::TenantPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Thời hạn của refresh token mới và hạn tuyệt đối của phiên ở khách `tenant` (khách chỉ siết được).
    pub(super) async fn session_limits(
        &self,
        tenant: &TenantContext,
    ) -> Result<(Duration, Duration), Error> {
        // Hai lần đọc nhỏ độc lập: chạy song song, đường đăng nhập / refresh chỉ chờ một vòng.
        tokio::try_join!(
            self.policy.session_ttl(tenant, self.refresh_token_ttl),
            self.policy.session_max(tenant, self.session_max),
        )
    }

    /// Đăng nhập bằng email và mật khẩu. Tài khoản chưa bật MFA: mở một họ refresh
    /// token mới. Đã bật: mở một lượt chờ mã ([`LoginOutcome::MfaRequired`]); token
    /// chỉ cấp ở [`complete_mfa`](Self::complete_mfa).
    ///
    /// Email đang bị khoá vì sai quá nhiều lần thì trả 429 ngay, KHÔNG kiểm mật khẩu
    /// — kẻ đoán không biết được lần đoán nào đúng.
    /// `user_agent`: header `User-Agent` của client, để người dùng nhận ra phiên này.
    #[cfg(test)]
    pub(crate) async fn login(
        &self,
        tenant: &TenantContext,
        email: &str,
        password: &str,
        user_agent: Option<&str>,
    ) -> Result<LoginOutcome, Error> {
        self.login_in(tenant, Realm::Staff, email, password, None, user_agent).await
    }

    /// Như [`login`](Self::login), cho tài khoản `realm`. Bộ đếm lần sai của người dùng cuối
    /// tách khỏi của nhân sự cùng email.
    /// `ip`: địa chỉ client — lần sai đếm theo cặp email + địa chỉ.
    pub(crate) async fn login_in(
        &self,
        tenant: &TenantContext,
        realm: Realm,
        email: &str,
        password: &str,
        ip: Option<std::net::IpAddr>,
        user_agent: Option<&str>,
    ) -> Result<LoginOutcome, Error> {
        let throttled = throttle_key(realm, email);
        let email_for_check = email;
        let email = throttled.as_str();
        // Tài khoản (nếu có) và mật khẩu đang lưu: dấu "mạng quen" gắn với nó; ID cho event / log khi sai.
        let account = current_account(tenant, realm, email_for_check).await?;
        let account_id = account.as_ref().map(|(id, _)| *id);
        let current = account.and_then(|(_, hash)| hash);
        // Lượt thử được giữ TRƯỚC khi kiểm mật khẩu; sai thì giữ làm một lần sai, đúng thì trả / xoá bên dưới. Mọi lỗi
        // giữa chừng không do mật khẩu trả lượt. Request bị huỷ giữa chừng (client ngắt) thì lượt nằm lại tới hết cửa
        // sổ, tính như một lần thử: không bao giờ vượt trần, chỉ chậm hơn — `Drop` không chạy được việc async để trả.
        let attempt = match self.throttle.reserve_login(tenant, email, ip, current.as_deref()).await
        {
            Ok(attempt) => attempt,
            Err(error) => {
                failures::refused(&error, account_id);
                return Err(error);
            }
        };
        let checked =
            self.users.verify_credentials_in(tenant, realm, email_for_check, password).await;
        let (user, hash) = match checked {
            Ok(found) => found,
            Err(error) => {
                if error.code() == "auth.invalid_credentials" {
                    let lock = self.throttle.fail(tenant, email, ip, attempt).await?;
                    failures::wrong_password(tenant, &self.outbox, account_id, lock).await;
                } else {
                    // Lỗi không do mật khẩu (database…): không tính là lần sai.
                    self.throttle.refund(tenant, email, ip, attempt).await?;
                }
                return Err(error);
            }
        };
        // Khách chỉ cho đăng nhập qua SSO: mật khẩu đúng cũng không mở phiên (kiểm SAU mật khẩu: email lạ và mật khẩu
        // sai vẫn cùng lỗi, không lộ ai là tài khoản khẩn cấp). Trả lượt như khi còn bước hai.
        if self.policy.sso_only_for(tenant, &user).await? {
            self.throttle.refund(tenant, email, ip, attempt).await?;
            return Err(sso_required());
        }
        let second_step = async {
            if self.mfa.status(tenant, user.id).await?.totp_enabled {
                return Ok(Some(true));
            }
            let all_staff = self.users.mfa_policy().all_staff(tenant).await?;
            let required = crate::role::passkey_required(tenant, user.id, all_staff).await?;
            Ok::<_, Error>(required.then_some(false))
        }
        .await;
        match second_step {
            // Mật khẩu đúng mà cần mã TOTP: trả lại lượt vừa giữ, nhưng chưa xoá các lần sai trước — đúng mật khẩu mới
            // là nửa đường.
            Ok(Some(true)) => {
                self.throttle.refund(tenant, email, ip, attempt).await?;
                return self.open_challenge(tenant, user.id, &Proof::Password(hash)).await;
            }
            // Mật khẩu đúng nhưng chưa đủ (phải dùng passkey): như MFA, trả lại lượt vừa giữ.
            Ok(Some(false)) => {
                self.throttle.refund(tenant, email, ip, attempt).await?;
                return Err(crate::role::passkey_required_error());
            }
            Ok(None) => {}
            Err(error) => {
                self.throttle.refund(tenant, email, ip, attempt).await?;
                return Err(error);
            }
        }
        self.throttle.succeed(tenant, email, ip, &hash).await?;
        let proof = Proof::Password(hash);
        let tokens = self.start_session(tenant, user.id, "password", user_agent, proof).await?;
        Ok(LoginOutcome::Tokens(tokens))
    }

    /// Người dùng `user_id` (đang đăng nhập) tự đổi mật khẩu, kèm mật khẩu hiện tại.
    ///
    /// Mỗi lần nhập sai mật khẩu hiện tại được tính vào login throttling của email như
    /// một lần đăng nhập sai: ai cầm được access token cũng không đoán mãi được mật
    /// khẩu. Đổi xong thì mọi phiên cũ kết thúc; trả cặp token của một phiên mới để
    /// client đang dùng không phải đăng nhập lại. `revoke_other`: gỡ luôn API key, passkey, liên kết
    /// đăng nhập ngoài như khi khôi phục mật khẩu (L-7 của rà soát bảo mật 2026-11).
    pub(crate) async fn change_password(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        current: &str,
        new: String,
        revoke_other: bool,
        user_agent: Option<&str>,
    ) -> Result<Tokens, Error> {
        // Mọi lỗi của đầu vào báo một lần.
        let problems: Vec<FieldError> = FieldError::blank("current_password", current)
            .into_iter()
            .chain(
                self.users
                    .password_problem(tenant, "new_password", &new, PasswordOwner::Account(user_id))
                    .await?,
            )
            .collect();
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let (_, checked) = self.check_password(tenant, user_id, current).await?;
        let mode = if revoke_other {
            crate::user::PasswordWrite::ChangeRevokingAll
        } else {
            crate::user::PasswordWrite::Change
        };
        // Chỉ ghi khi mật khẩu vẫn là bản vừa kiểm: một lần đặt lại qua mail (hay đổi khác) commit giữa chừng thì mật
        // khẩu cũ không đè lên được nó.
        let actor = Actor::user(user_id);
        self.users
            .write_password_if(tenant, actor, user_id, "new_password", new, mode, Some(&checked))
            .await?;
        self.start_session(tenant, user_id, "password_change", user_agent, Proof::Active).await
    }

    /// Mở phiên cho người dùng `user_id` vừa chứng minh qua kênh khác (vd chấp nhận lời mời bằng
    /// link trong mail tới chính email đó). Tài khoản bị khoá thì từ chối.
    pub(crate) async fn open_session(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        method: &str,
        user_agent: Option<&str>,
    ) -> Result<Tokens, Error> {
        self.start_session(tenant, user_id, method, user_agent, Proof::Active).await
    }

    /// Người dùng `user_id` vừa chứng minh bằng link qua email: bật MFA thì vẫn cần mã
    /// (như `/login`), không thì mở phiên. Tài khoản bị khoá thì từ chối.
    ///
    /// `password_hash`: hash mật khẩu (hay "không có") đọc dưới khoá dòng người dùng trong CÙNG transaction đã tiêu
    /// link. Phiên chỉ được mở khi mật khẩu vẫn y như lúc đó (kiểm lại dưới khoá trong transaction cấp phiên): đổi /
    /// đặt lại mật khẩu chen giữa hai transaction thu hồi mọi phiên và link đang chờ, nên link vừa tiêu không được mở
    /// phiên sống sót sau lần đổi đó — trả `auth.invalid_credentials`.
    pub(crate) async fn login_with_link(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        password_hash: Option<String>,
        user_agent: Option<&str>,
    ) -> Result<LoginOutcome, Error> {
        let proof = Proof::Unchanged(password_hash);
        self.login_proven(tenant, user_id, "email_link", user_agent, proof).await
    }

    /// Người dùng `user_id` vừa đăng nhập bằng nhà cung cấp ngoài: danh tính `subject` ở nhà cung cấp `provider_id` đã
    /// liên kết với tài khoản. Như [`login_with_link`](Self::login_with_link), và liên kết phải còn lúc cấp (lượt chờ mã
    /// hay phiên): đặt lại mật khẩu chen giữa (gỡ mọi liên kết) hay khoá tài khoản chen giữa thì không cấp.
    pub(crate) async fn login_with_identity(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        provider_id: Uuid,
        subject: &str,
        user_agent: Option<&str>,
    ) -> Result<LoginOutcome, Error> {
        let proof = Proof::Identity(provider_id, subject.to_owned());
        self.login_proven(tenant, user_id, "oidc", user_agent, proof).await
    }

    /// Người dùng `user_id` vừa chứng minh qua kênh `method` (`email_link`, `oidc`): bật MFA thì vẫn cần mã như
    /// `/login`, không thì mở phiên; tài khoản bị khoá thì từ chối. Điều đã chứng minh `proof` kiểm lại khi cấp.
    async fn login_proven(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        method: &str,
        user_agent: Option<&str>,
        proof: Proof,
    ) -> Result<LoginOutcome, Error> {
        // Bản mới nhất: tài khoản vừa tạo (đăng nhập lần đầu bằng nhà cung cấp ngoài) có thể chưa tới bản sao đọc.
        let user =
            self.users.get_latest(tenant, user_id).await?.ok_or_else(token::invalid_token)?;
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        if method != "oidc" && self.policy.sso_only_for(tenant, &user).await? {
            return Err(sso_required());
        }
        if self.mfa.status(tenant, user.id).await?.totp_enabled {
            return self.open_challenge(tenant, user.id, &proof).await;
        }
        let all_staff = self.users.mfa_policy().all_staff(tenant).await?;
        if crate::role::passkey_required(tenant, user.id, all_staff).await? {
            return Err(crate::role::passkey_required_error());
        }
        let tokens = self.start_session(tenant, user.id, method, user_agent, proof).await?;
        Ok(LoginOutcome::Tokens(tokens))
    }

    /// Mở lượt chờ mã MFA cho `user_id` — chỉ khi điều vừa chứng minh `proof` còn đúng (cùng transaction, dưới khoá dòng
    /// người dùng). Bước nhập mã sau đó chỉ còn kiểm lượt chờ, mà đổi mật khẩu / khoá tài khoản xoá mọi lượt chờ đã mở:
    /// lượt mở sau lần đổi đó (bằng mật khẩu cũ đã kiểm trước) không được sống sót.
    async fn open_challenge(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        proof: &Proof,
    ) -> Result<LoginOutcome, Error> {
        let transaction = tenant.db().begin_write().await?;
        if !proof.holds(&transaction, user_id).await? {
            transaction.rollback().await?;
            return Err(proof.refused());
        }
        let raw = challenge::open_in(&transaction, tenant, user_id, now()).await?;
        transaction.commit().await?;
        Ok(LoginOutcome::MfaRequired {
            mfa_token: link_token(tenant, &raw),
            expires_in: challenge::CHALLENGE_TTL_SECONDS.unsigned_abs(),
        })
    }

    /// Mở phiên cho người dùng `user_id` vừa chứng minh bằng passkey (đã kiểm ở
    /// `PasskeyService`). Tài khoản bị khoá thì từ chối.
    pub(crate) async fn login_with_passkey(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        passkey_id: Uuid,
        user_agent: Option<&str>,
    ) -> Result<Tokens, Error> {
        let user = self
            .users
            .get(tenant, user_id)
            .await?
            .ok_or_else(|| crate::user::user_not_found(user_id))?;
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        if self.policy.sso_only_for(tenant, &user).await? {
            return Err(sso_required());
        }
        let proof = Proof::Passkey(passkey_id);
        self.start_session(tenant, user_id, "passkey", user_agent, proof).await
    }

    /// Kiểm mật khẩu hiện tại của người dùng `user_id` trước một việc nhạy cảm (đổi mật
    /// khẩu, đổi email). Sai thì `auth.wrong_password` và tính vào login throttling.
    ///
    /// Trả kèm hash mật khẩu vừa kiểm: bên cấp quyền mới (API key) đưa nó vào
    /// [`lock_grant`] trong transaction ghi của mình.
    /// Dịch vụ tài khoản phiên dùng chung.
    pub(crate) fn users(&self) -> &Arc<UserService> {
        &self.users
    }

    pub(crate) async fn check_password(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        current: &str,
    ) -> Result<(User, String), Error> {
        let user = self
            .users
            .get(tenant, user_id)
            .await?
            .ok_or_else(|| crate::user::user_not_found(user_id))?;
        // Đếm và kiểm theo tài khoản (không theo email: người dùng cuối chỉ có số điện thoại có email rỗng, nhiều tài khoản
        // cùng email rỗng).
        let key = account_key(user.id);
        self.throttle.reserve(tenant, &key).await?;
        match self.users.verify_password_of(tenant, user.id, current).await {
            Ok(verified) => {
                self.throttle.clear(tenant, &key).await?;
                Ok(verified)
            }
            Err(error) if error.code() == INVALID_CREDENTIALS => Err(crate::user::wrong_password()),
            Err(error) => Err(error),
        }
    }

    /// Bắt đầu bật TOTP cho người dùng `user_id`, kèm mật khẩu hiện tại (sai thì tính vào login
    /// throttling như [`check_password`](Self::check_password)): access token bị lộ không đủ để
    /// gắn ứng dụng authenticator của kẻ gian vào tài khoản rồi khoá chủ thật ở ngoài.
    pub(crate) async fn start_totp<'a>(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        confirm: impl Into<crate::reauth::Confirm<'a>>,
    ) -> Result<crate::mfa::TotpSetup, Error> {
        // Tài khoản chờ xác minh email: từ chối trước bước xác nhận lại (lần quyết định ở `MfaService::start_totp`,
        // dưới khoá dòng).
        crate::pending_registration::refuse_pending(tenant, user_id).await?;
        let user = confirm.into().check_mailbox_when_pending(self, tenant, user_id).await?;
        self.mfa.start_totp(tenant, user.id, &user.email).await
    }

    /// Người dùng `user_id` tự xoá tài khoản của mình, kèm mật khẩu hiện tại (sai thì
    /// tính vào login throttling như [`check_password`](Self::check_password)).
    pub(crate) async fn delete_own_account<'a>(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        confirm: impl Into<crate::reauth::Confirm<'a>>,
    ) -> Result<(), Error> {
        confirm.into().check(self, tenant, user_id).await?;
        self.users.delete(tenant, Actor::user(user_id), user_id).await
    }

    /// Bước hai của đăng nhập: `code` là mã TOTP hoặc một recovery code. Mỗi lần sai
    /// được tính vào trần lần sai lớp thứ hai của tài khoản (`MfaService::check_second_factor`). Khách lấy từ
    /// `mfa_token` (`request`: khách của request, nếu xác định được — xem [`token::resolve`]);
    /// trả kèm khách đó.
    pub(crate) async fn complete_mfa(
        &self,
        request: Option<&TenantContext>,
        mfa_token: &str,
        code: &str,
        user_agent: Option<&str>,
    ) -> Result<(TenantContext, Tokens), Error> {
        let Some((tenant, raw)) = token::resolve(&self.tenants, request, mfa_token).await? else {
            return Err(challenge::invalid_mfa_token());
        };
        let tokens = self.complete_mfa_in(&tenant, raw, code, user_agent).await?;
        Ok((tenant, tokens))
    }

    async fn complete_mfa_in(
        &self,
        tenant: &TenantContext,
        mfa_token: &str,
        code: &str,
        user_agent: Option<&str>,
    ) -> Result<Tokens, Error> {
        let (challenge_id, user_id) = challenge::claim_attempt(tenant, mfa_token, now()).await?;
        let user =
            self.users.get(tenant, user_id).await?.ok_or_else(challenge::invalid_mfa_token)?;
        // Trần lần sai theo tài khoản (chung với xác nhận lại, tắt TOTP…): lượt đăng nhập mới không mở thêm lượt đoán.
        if !self.mfa.check_second_factor(tenant, user.id, code, true).await? {
            return Err(Error::unauthenticated(
                "auth.invalid_mfa_code",
                "The code is wrong, expired or already used. Enter the current code from your \
                 authenticator app, or an unused recovery code.",
            ));
        }

        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        let proof = Proof::Challenge(challenge_id);
        self.start_session(tenant, user.id, "password_and_mfa", user_agent, proof).await
    }

    /// Mở một họ refresh token mới và cấp cặp token đầu tiên.
    /// `method`: cách đã xác thực (`password`, `password_and_mfa`), ghi vào audit.
    ///
    /// `proof`: điều đã chứng minh người dùng, kiểm lại TRONG transaction cấp phiên.
    /// Đổi / đặt lại mật khẩu ghi dòng người dùng, xoá lượt chờ MFA và passkey trong
    /// transaction của nó, nên một trong hai bên chờ bên kia: mật khẩu đổi giữa lúc kiểm và
    /// lúc cấp thì không cấp; cấp trước thì phiên bị thu hồi cùng các phiên khác.
    async fn start_session(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        method: &str,
        user_agent: Option<&str>,
        proof: Proof,
    ) -> Result<Tokens, Error> {
        let (ttl, max) = self.session_limits(tenant).await?;
        let now = now();
        // Phiên mới: token đầu tiên cũng không sống quá hạn tuyệt đối của phiên.
        let expires_at = now + ttl.min(max);
        let user_agent = user_agent
            .map(str::trim)
            .filter(|agent| !agent.is_empty())
            .map(|agent| agent.chars().take(USER_AGENT_MAX_CHARS).collect());
        let family_id = Uuid::now_v7();
        // Đăng nhập có yếu tố thứ hai hay bằng passkey: `acr` = `mfa`.
        let multi_factor = matches!(method, "password_and_mfa" | "passkey");
        let session = SessionDetails {
            started_at: now,
            authenticated_at: now,
            multi_factor,
            user_agent,
            sign_in_method: Some(method.to_owned()),
            country: None,
        };
        let (refresh_token, row) =
            new_refresh_token(tenant, user_id, family_id, now, expires_at, session)?;
        let transaction = tenant.db().begin_write().await?;
        if !proof.holds(&transaction, user_id).await? {
            transaction.rollback().await?;
            return Err(proof.refused());
        }
        transaction.insert(row).exec().await?;
        // Lúc mở phiên gần nhất, cho danh sách người dùng (đề bài giao diện B1).
        transaction
            .update::<crate::user::entity::UserRow>()
            .set(crate::user::entity::UserRow::LAST_SIGN_IN_AT, Some(now))
            .filter(crate::user::entity::UserRow::ID.eq(user_id))
            .exec()
            .await?;
        let event = events::SignedIn { after: events::SignInMethod { method: method.to_owned() } };
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, Actor::user(user_id), subject, &event).await?;
        // Tài khoản khẩn cấp: mỗi lần đăng nhập có event riêng để báo mọi quản trị viên.
        crate::role::emergency::record_emergency_sign_in(
            &transaction,
            tenant,
            &self.outbox,
            user_id,
            method,
        )
        .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, "signed in");
        let session =
            Stamp { id: family_id, authenticated_at: now, multi_factor, ends_at: expires_at };
        self.tokens(tenant, user_id, session, &refresh_token, expires_at, now).await
    }

    /// Token "xem như", xem [`token::AccessTokens::issue_view_as`].
    pub(crate) async fn issue_view_as(
        &self,
        tenant: autoxide_kernel::tenancy::TenantId,
        target: Uuid,
        actor: Uuid,
        session: Uuid,
        now: Timestamp,
        expires_at: Timestamp,
    ) -> Result<String, Error> {
        self.access_tokens.issue_view_as(tenant, target, actor, session, now, expires_at).await
    }

    /// Kiểm access token `token` (không có chữ `Bearer`): khách ghi trong token, người dùng, phiên,
    /// lần xác thực gần nhất. Chữ ký đã kiểm bằng khoá của đúng khách đó; chưa hỏi database nào.
    pub(crate) async fn verify_access(&self, token: &str) -> Result<token::Verified, Error> {
        self.access_tokens.verify(token, Timestamp::now()).await
    }

    /// Như [`verify_access`](Self::verify_access) với nguyên giá trị header `Authorization` (`Bearer …`).
    pub(crate) async fn verify_bearer(
        &self,
        authorization: Option<&str>,
    ) -> Result<token::Verified, Error> {
        self.verify_access(bearer_token(authorization)?).await
    }

    /// Người dùng `user_id` của một access token đã kiểm, tra ở khách `tenant` của token: không
    /// còn thì token sai; bị khoá thì `auth.user_disabled`. Cho test: request đi qua
    /// `RequestAuthenticator`, đọc người dùng cùng quyền trong một câu.
    #[cfg(test)]
    pub(crate) async fn token_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<User, Error> {
        let user = self.users.get(tenant, user_id).await?.ok_or_else(token::invalid_token)?;
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        Ok(user)
    }

    /// Người dùng của access token trong header `Authorization` (nguyên giá trị), ở khách
    /// `tenant` đã biết: token của khách khác là token sai. Cho test; request đi qua
    /// `RequestAuthenticator` (khách lấy từ token).
    #[cfg(test)]
    pub(crate) async fn authenticate(
        &self,
        tenant: &TenantContext,
        authorization: Option<&str>,
    ) -> Result<User, Error> {
        let verified = self.verify_access(bearer_token(authorization)?).await?;
        if verified.tenant != tenant.id() {
            return Err(token::invalid_token());
        }
        self.token_user(tenant, verified.user).await
    }

    /// Cặp token của khách `tenant`: access token mang `tid`, refresh token (phần thô
    /// `refresh_token`) mang khách như token trong link.
    async fn tokens(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Stamp,
        refresh_token: &str,
        refresh_token_expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<Tokens, Error> {
        let access_token = self.access_tokens.issue(tenant.id(), user_id, now, session).await?;
        Ok(Tokens {
            access_token,
            // Access token không sống quá phiên (xem `AccessTokens::issue`): báo đúng thời gian còn lại.
            expires_in: self
                .access_tokens
                .ttl()
                .as_secs()
                .min(u64::try_from((session.ends_at - now).as_secs()).unwrap_or(0)),
            refresh_token: link_token(tenant, refresh_token),
            refresh_token_expires_at,
            session_id: session.id,
        })
    }
}

/// Refresh token còn dùng được của người dùng `user_id`: mỗi phiên đúng một dòng.
fn live_tokens(user_id: Uuid, now: Timestamp) -> autoxide_kernel::db::Cond<RefreshTokenRow> {
    autoxide_kernel::db::Cond::all()
        .with(RefreshTokenRow::USER_ID.eq(user_id))
        .with(RefreshTokenRow::USED_AT.is_null())
        .with(RefreshTokenRow::REVOKED_AT.is_null())
        .with(RefreshTokenRow::EXPIRES_AT.gt(now))
}

/// Phiên (họ refresh token) và lần xác thực gần nhất của nó, cho access token sắp cấp.
#[derive(Clone, Copy)]
pub(crate) struct Stamp {
    pub id: Uuid,
    pub authenticated_at: Timestamp,
    /// Lần xác thực đó có yếu tố thứ hai hay passkey (`acr` = `mfa`).
    pub multi_factor: bool,
    /// Hạn của refresh token đang sống của phiên (không quá hạn tuyệt đối của phiên): access token cấp kèm không sống
    /// quá mốc này, để phiên hết hạn thì mọi token của nó cũng hết.
    pub ends_at: Timestamp,
}

/// Lấy token từ giá trị header `Authorization: Bearer <token>` (RFC 6750). Chữ
/// `Bearer` không phân biệt hoa thường.
pub(crate) fn bearer_token(authorization: Option<&str>) -> Result<&str, Error> {
    let missing = || Error::unauthenticated("auth.missing_token", "You need to sign in.");
    let value = authorization.ok_or_else(missing)?.trim();
    let (scheme, token) = value.split_once(' ').ok_or_else(missing)?;
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(missing());
    }
    Ok(token)
}

/// Bây giờ, cắt tới micro giây để hai database lưu cùng một giá trị.
fn now() -> Timestamp {
    Timestamp::now()
}

/// Khoá của login throttling: email của nhân sự giữ nguyên (bộ đếm cũ còn hiệu lực), của người
/// mua có tiền tố — sai mật khẩu ở khách không khoá đăng nhập của nhân sự cùng email.
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod mfa_login_tests;
#[cfg(test)]
mod mfa_proof_tests;

#[cfg(test)]
mod change_password_tests;

/// Thử phá header `Authorization`.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn header_bat_ky_khong_panic(raw in proptest::option::of("\\PC{0,120}")) {
            if let Ok(token) = bearer_token(raw.as_deref()) {
                prop_assert!(!token.is_empty() && token == token.trim());
            }
        }

        #[test]
        fn bearer_khong_phan_biet_hoa_thuong(
            scheme in "[bB][eE][aA][rR][eE][rR]",
            token in "[A-Za-z0-9._~+/=-]{1,80}",
        ) {
            let header = format!("{scheme} {token}");
            prop_assert_eq!(bearer_token(Some(&header)).unwrap(), token.as_str());
        }
    }
}
