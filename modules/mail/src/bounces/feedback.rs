//! Phản hồi của nhà cung cấp gửi mail (dội cứng, khiếu nại spam) vào sổ dội — khung trung lập, không mang tên hãng.
//!
//! Bộ nối của một hãng (module ở repo riêng) nhận webhook của hãng, tự kiểm chữ ký, rồi gọi `dyn MailFeedback`
//! (cùng process) hay `POST /api/v1/mail/feedback` (bằng API key có `mail.feedback.write`, khi bộ nối chạy ngoài).
//! Hai đường cùng một service bên dưới.

use autoxide_kernel::access::{Permission, Principal, Risk};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;

use super::{Bounces, address_of, now};
use crate::api::{Feedback, FeedbackKind, FeedbackOutcome, MailFeedback};

/// Ghi phản hồi của nhà cung cấp mail: làm địa chỉ bị chặn được, nên tách khỏi quyền xem.
pub(crate) const FEEDBACK_WRITE: Permission = Permission::new(
    "mail.feedback.write",
    "Report what a mail provider said about this tenant's recipients (hard bounces, spam complaints); \
     it suppresses addresses. For provider connectors.",
)
.with_risk(Risk::Write);

impl Bounces {
    /// Ghi một phản hồi; `Principal` đã được kiểm ở bên gọi (REST) hay là chính bộ nối trong process.
    pub(crate) async fn record_feedback(
        &self,
        tenant: &TenantContext,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error> {
        let Some(address) = address_of(&feedback.email) else {
            return Err(Error::validation(vec![FieldError::new(
                "email",
                "email",
                "must be a mail address, like `ada@example.com`",
            )]));
        };
        let at = now();
        // Mã băm người nhận của nhật ký thư: tính trước khi mở transaction (đọc khoá của khách).
        let hash = match &self.messages {
            Some(messages) => Some(messages.recipient_hash(tenant, &address).await?),
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        let code = feedback.code.as_deref().map(str::trim).filter(|code| !code.is_empty());
        let (suppressed, status) = match feedback.kind {
            FeedbackKind::HardBounce => {
                let label = code.unwrap_or("provider");
                let suppressed =
                    self.record_hard_at(&transaction, tenant, &address, label, at).await?;
                (suppressed, crate::messages::Status::Bounced)
            }
            FeedbackKind::Complaint => {
                let suppressed = self.record_complaint(&transaction, tenant, &address, at).await?;
                (suppressed, crate::messages::Status::Complained)
            }
        };
        // Nhật ký thư: thư đã gửi gần nhất tới địa chỉ này đổi trạng thái, cùng transaction với sổ dội; sổ dội gắn với
        // tài khoản nhận của thư đó (nếu có).
        if let (Some(messages), Some(hash)) = (&self.messages, hash) {
            let user = messages.reported(&transaction, hash, status, code).await?;
            self.link_user(&transaction, &address, user).await?;
        }
        transaction.commit().await?;
        Ok(FeedbackOutcome { suppressed })
    }

    /// Như [`record_feedback`](Self::record_feedback), cho người gọi qua REST / MCP: cần `mail.feedback.write`.
    pub(crate) async fn feedback_as(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error> {
        principal.require(&FEEDBACK_WRITE)?;
        self.record_feedback(tenant, feedback).await
    }
}

#[autoxide_kernel::async_trait]
impl MailFeedback for Bounces {
    async fn record(
        &self,
        tenant: &TenantContext,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error> {
        self.record_feedback(tenant, feedback).await
    }
}
