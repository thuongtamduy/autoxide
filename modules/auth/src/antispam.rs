//! Chống spam cho endpoint công khai của `auth` (đăng ký, quên mật khẩu, link đăng nhập, nhận lời mời), dùng
//! `SpamGuard` của kernel. Bật bằng `AUTOXIDE_AUTH_ANTISPAM`; tắt (mặc định) thì chỉ còn giới hạn theo mạng và theo email
//! bên dưới (không token form, không đề).
//!
//! Hai pha như kernel quy định:
//! 1. [`PublicForms::check`] TRƯỚC mọi việc nặng (hash mật khẩu, ghi): token form ký theo khách, đúng `scope`,
//!    chưa hết hạn, và lời giải đề (ALTCHA khi `AUTOXIDE_ANTISPAM_CHALLENGE=altcha`). Thiếu / sai: lỗi
//!    `antispam.*` của kernel (400).
//! 2. [`Pass::claim_in`] / [`Pass::claim`] giữ nonce của token (bảng `auth_antispam_nonces`): token dùng một lần.
//!    Gửi lại cùng token thì bên gọi trả lời như lần đầu mà không làm gì (endpoint 202 như nhau), hay báo
//!    `auth.form_token_used` (nhận lời mời).
//!
//! `auth` không có hàng chờ duyệt: kết luận `Quarantine` (gửi nhanh hơn `AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS`, bên
//! giải đề không trả lời) vẫn cho qua và ghi log — chặn lặng lẽ thì người thật chờ mail không bao giờ tới.
//!
//! Giới hạn theo khối địa chỉ và theo email (mỗi form, mỗi giờ; `AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR`,
//! `…_PER_EMAIL_PER_HOUR`, bảng `auth_throttle`) LUÔN áp, kể cả khi tắt antispam: bật thì đi vào `SpamGuard`, tắt thì
//! [`PublicForms::check`] tự đếm. Không có chúng thì một máy gửi form đăng ký / quên mật khẩu không giới hạn: mỗi lần một
//! mail tới địa chỉ bên thứ ba, lấp hết hạn mức gửi thư của khách. Theo email có giá: ai cũng gửi được email của người
//! khác, nên quá trần thì người thật phải chờ mail đặt lại mật khẩu / link đăng nhập tới hết giờ — trần mặc định đủ rộng
//! cho người thật, và mail vẫn có cooldown theo tài khoản (`COOLDOWN_SECONDS`). Giới hạn theo địa chỉ mới là cái chặn
//! bot: không có chúng thì không bật ALTCHA, bot chỉ cần thêm một GET lấy token cho mỗi lần gửi. Vượt giới hạn trả 429 `auth.form_rate_limited` kèm `Retry-After` thay vì
//! "nhận rồi" như kernel làm với người lạ: người thật đợi mail đặt lại mật khẩu cần biết phải chờ, còn câu trả lời
//! không lộ email có tài khoản hay không (đếm trước khi tra tài khoản, như nhau với mọi email).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::antispam::{Checked, Claim, Limits, SpamGuard, Submission, Verdict};
use autoxide_kernel::unstable::throttle::Throttle;

/// Tên module của bảng nonce (`auth_antispam_nonces`).
const MODULE: &str = "auth";

/// Form công khai của `auth`; `scope` là giá trị gửi cho `GET /api/v1/antispam/token?scope=…`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    Registration,
    PasswordReset,
    LoginLink,
    Invitation,
}

impl Form {
    /// Loại khoá đếm theo mạng của form khi antispam tắt.
    const fn network_kind(self) -> &'static str {
        match self {
            Form::Registration => "form-net:auth:registration",
            Form::PasswordReset => "form-net:auth:password-reset",
            Form::LoginLink => "form-net:auth:login-link",
            Form::Invitation => "form-net:auth:invitation",
        }
    }

    pub(crate) const fn scope(self) -> &'static str {
        match self {
            Form::Registration => "auth:registration",
            Form::PasswordReset => "auth:password-reset",
            Form::LoginLink => "auth:login-link",
            Form::Invitation => "auth:invitation",
        }
    }
}

/// Token form và lời giải đề người gọi gửi kèm thân request, cùng địa chỉ của họ.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FormProof<'a> {
    pub token: Option<&'a str>,
    pub challenge: Option<&'a str>,
    /// `None`: không biết (gọi thẳng service trong test).
    pub client: Option<&'a ClientInfo>,
    /// Email người gửi tự nêu (đăng ký, quên mật khẩu, link đăng nhập): giới hạn theo email.
    pub email: Option<&'a str>,
}

/// Bộ kiểm của các form công khai; `guard` `None`: antispam tắt, chỉ còn giới hạn theo mạng và theo email.
//
// `Arc`: một `SpamGuard` dùng chung cho mọi service (clone chỉ tăng bộ đếm tham chiếu).
#[derive(Clone, Default)]
pub(crate) struct PublicForms {
    guard: Option<Arc<SpamGuard>>,
    limits: Limits,
    /// Cùng hai giới hạn, đếm ở đây khi không có `guard`.
    per_address: Option<Throttle>,
    per_email: Option<Throttle>,
}

/// Cửa sổ của giới hạn theo địa chỉ và theo email.
const WINDOW: std::time::Duration = std::time::Duration::from_secs(3600);

impl PublicForms {
    /// Bật khi có `guard`; `per_address` / `per_email`: số lần gửi mỗi form mỗi giờ (0: không giới hạn kiểu đó).
    pub(crate) fn new(
        guard: Option<Arc<SpamGuard>>,
        per_address: u32,
        per_email: u32,
    ) -> Result<Self, Error> {
        let throttle =
            |limit: u32| (limit > 0).then(|| Throttle::new(MODULE, limit, WINDOW)).transpose();
        let (per_address, per_email) = (throttle(per_address)?, throttle(per_email)?);
        let limits = Limits::default().ip(per_address.clone()).email(per_email.clone());
        Ok(PublicForms { guard, limits, per_address, per_email })
    }

    /// Pha một, trước mọi việc nặng. `principal`: người gọi đã đăng nhập (nhận lời mời bằng tài khoản sẵn có) — kernel
    /// không đòi token của họ.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        form: Form,
        proof: FormProof<'_>,
        principal: Option<&Principal>,
    ) -> Result<Pass, Error> {
        let Some(guard) = &self.guard else {
            // Người đã đăng nhập (nhận lời mời bằng tài khoản sẵn có) không qua form công khai.
            if principal.is_none() {
                self.limit(tenant, form, proof).await?;
            }
            return Ok(Pass(None));
        };
        let unknown = ClientInfo::default();
        let submission = Submission::new(form.scope(), proof.client.unwrap_or(&unknown))
            .principal(principal)
            .form_token(proof.token)
            .challenge(proof.challenge)
            .email(proof.email);
        let checked = guard.check(tenant, &submission, &self.limits).await?;
        if let Some(seconds) = checked.retry_after() {
            tracing::info!(form = form.scope(), seconds, "public form over its rate limit");
            return Err(rate_limited(seconds));
        }
        match &checked.verdict {
            Verdict::Accept => {}
            Verdict::Quarantine { reasons } => {
                tracing::info!(
                    form = form.scope(),
                    ?reasons,
                    "public form let through with spam signals"
                );
            }
            Verdict::Discard { reason } => {
                tracing::info!(form = form.scope(), reason, "public form dropped as spam");
            }
        }
        Ok(Pass(Some(checked)))
    }
}

impl PublicForms {
    /// Giới hạn theo mạng rồi theo email của `form` khi antispam tắt (cùng ý nghĩa với `Limits` của `SpamGuard`). Đếm
    /// TRƯỚC khi tra tài khoản: như nhau với mọi email.
    async fn limit(
        &self,
        tenant: &TenantContext,
        form: Form,
        proof: FormProof<'_>,
    ) -> Result<(), Error> {
        let ip = proof.client.and_then(|client| client.ip);
        if let (Some(throttle), Some(ip)) = (&self.per_address, ip) {
            // Cùng cách gom của `SpamGuard`: IPv4 theo /24, IPv6 theo /64 (`address_key`).
            let ip = match ip {
                std::net::IpAddr::V4(v4) => {
                    std::net::IpAddr::V4(std::net::Ipv4Addr::from(u32::from(v4) & 0xFFFF_FF00))
                }
                other => other,
            };
            let key = autoxide_kernel::unstable::throttle::address_key(form.network_kind(), ip);
            refuse(form, throttle.hit(tenant, &key).await?)?;
        }
        let email = proof.email.map(autoxide_kernel::unstable::email::normalize);
        if let (Some(throttle), Some(email)) =
            (&self.per_email, email.filter(|email| !email.is_empty()))
        {
            let key = format!("form-email:{}:{email}", form.scope());
            refuse(form, throttle.hit(tenant, &key).await?)?;
        }
        Ok(())
    }
}

fn refuse(form: Form, outcome: autoxide_kernel::unstable::throttle::Outcome) -> Result<(), Error> {
    match outcome {
        autoxide_kernel::unstable::throttle::Outcome::Allowed => Ok(()),
        autoxide_kernel::unstable::throttle::Outcome::Limited { retry_after } => {
            tracing::info!(
                form = form.scope(),
                seconds = retry_after,
                "public form over its rate limit"
            );
            Err(rate_limited(retry_after))
        }
    }
}

/// Kết quả pha một, chờ giữ nonce.
#[derive(Debug)]
pub(crate) struct Pass(Option<Checked>);

impl Pass {
    /// Pha hai trong `transaction` của bên gọi: `true` là lần đầu, làm tiếp; `false` là token đã dùng (hay bài bị
    /// loại) — bên gọi không làm gì.
    pub(crate) async fn claim_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
    ) -> Result<bool, Error> {
        let Some(checked) = &self.0 else { return Ok(true) };
        if matches!(checked.verdict, Verdict::Discard { .. }) {
            return Ok(false);
        }
        Ok(checked.claim(transaction, tenant, MODULE, None).await? == Claim::New)
    }

    /// Như [`claim_in`](Self::claim_in), trong một transaction ghi ngắn của riêng nó (tắt thì không ghi gì).
    pub(crate) async fn claim(&self, tenant: &TenantContext) -> Result<bool, Error> {
        if self.0.is_none() {
            return Ok(true);
        }
        let transaction = tenant.db().begin_write().await?;
        let fresh = self.claim_in(&transaction, tenant).await?;
        transaction.commit().await?;
        Ok(fresh)
    }
}

/// Gửi lại token form đã dùng ở chỗ không trả lời lại được như lần đầu.
pub(crate) fn token_used(form: Form) -> Error {
    Error::bad_request(
        "auth.form_token_used",
        "This form token was already used. Get a new one from `GET /api/v1/antispam/token?scope={scope}` \
         and send the form again.",
    )
    .with_param("scope", form.scope())
}

/// Vượt giới hạn gửi form (theo khối địa chỉ hay theo email).
fn rate_limited(seconds: u64) -> Error {
    Error::too_many_requests(
        "auth.form_rate_limited",
        "Too many requests from this network or for this email. Wait {seconds} seconds, then try again.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(seconds)
}
