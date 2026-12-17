//! Địa chỉ nhận tin về một yêu cầu (`contact_email`, `contact_locale` trên dòng yêu cầu): kiểu dữ liệu, hạn giữ sau khi
//! đóng, job xoá và trait `OutcomeRecipients` cho bên gửi thư.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use uuid::Uuid;

use crate::entity::Request;
use crate::service::{PrivacyService, now};

/// Địa chỉ nhận tin về yêu cầu: giữ trên dòng yêu cầu tới [`CONTACT_KEEP_HOURS`] giờ sau khi đóng (xem
/// [`PrivacyService::purge_contacts`]).
#[derive(Debug, Clone)]
pub(crate) struct Contact {
    pub email: String,
    /// `vi` / `en` từ `Accept-Language`; `None`: mặc định của bên gửi (tool MCP không có ngôn ngữ).
    pub locale: Option<String>,
}

/// Số giờ giữ địa chỉ nhận tin sau khi yêu cầu đóng: đủ cho bên gửi thư nhận event, kể cả giao lại sau sự cố.
pub(crate) const CONTACT_KEEP_HOURS: i64 = 24;

impl PrivacyService {
    /// Xoá địa chỉ nhận tin của yêu cầu đã đóng quá [`CONTACT_KEEP_HOURS`] giờ, của mọi khách (job nhắc hạn gọi mỗi giờ).
    /// Trả số yêu cầu đã xoá địa chỉ.
    pub(crate) async fn purge_contacts(
        sweep: &autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        let cutoff = now() - Duration::from_hours(CONTACT_KEEP_HOURS);
        let transaction = sweep.begin_write().await?;
        let cleared = transaction
            .update::<Request>()
            .set(Request::CONTACT_EMAIL, None::<String>)
            .set(Request::CONTACT_LOCALE, None::<String>)
            .filter(Request::CLOSED_AT.lte(Some(cutoff)))
            .filter(Request::CONTACT_EMAIL.is_not_null())
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(cleared)
    }

    /// Địa chỉ báo kết quả của yêu cầu `request_id` (xem [`crate::api::OutcomeRecipients`]); `None` khi không có hay đã
    /// xoá, hay chủ thể đã bị xoá.
    pub(crate) async fn outcome_recipient(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<crate::api::OutcomeRecipient>, Error> {
        let request = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(request_id))
            .one()
            .await?;
        Ok(request.filter(|request| request.subject_deleted_at.is_none()).and_then(|request| {
            request
                .contact_email
                .map(|email| crate::api::OutcomeRecipient::new(email, request.contact_locale))
        }))
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::OutcomeRecipients for PrivacyService {
    async fn outcome_recipient(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<crate::api::OutcomeRecipient>, Error> {
        PrivacyService::outcome_recipient(self, tenant, request_id).await
    }
}
