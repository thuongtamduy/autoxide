//! Chống spam cho endpoint công khai của `auth` (đăng ký, quên mật khẩu, link đăng nhập, nhận lời mời), dùng
//! `SpamGuard` của kernel. Bật bằng `AUTOXIDE_AUTH_ANTISPAM`; tắt (mặc định) thì mọi bước ở đây không làm gì.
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

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::antispam::{Checked, Claim, Limits, SpamGuard, Submission, Verdict};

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
}

/// Bộ kiểm của các form công khai; `None` bên trong: tắt.
//
// `Arc`: một `SpamGuard` dùng chung cho mọi service (clone chỉ tăng bộ đếm tham chiếu).
#[derive(Clone, Default)]
pub(crate) struct PublicForms {
    guard: Option<Arc<SpamGuard>>,
}

impl PublicForms {
    /// Bật khi có `guard`.
    pub(crate) fn new(guard: Option<Arc<SpamGuard>>) -> Self {
        PublicForms { guard }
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
        let Some(guard) = &self.guard else { return Ok(Pass(None)) };
        let unknown = ClientInfo::default();
        let submission = Submission::new(form.scope(), proof.client.unwrap_or(&unknown))
            .principal(principal)
            .form_token(proof.token)
            .challenge(proof.challenge);
        let checked = guard.check(tenant, &submission, &Limits::default()).await?;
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
