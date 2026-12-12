//! Lịch sử từng lần thử gửi của một lần gửi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::{WebhookService, delivery_not_found, visible};
use crate::entity::{AttemptRow, DeliveryRow, EndpointRow};
use crate::permissions::WEBHOOKS_MANAGE;

/// Một lần thử gửi.
pub(crate) type Attempt = AttemptRow;

impl WebhookService {
    /// Một trang lần thử của lần gửi `delivery_id`, mới trước (mặc định); lần gửi tới endpoint ngoài phạm vi người gọi
    /// thì 404 như không có.
    pub(crate) async fn attempts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        delivery_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Attempt>, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        let read = tenant.db().read();
        // Chỉ cột cần để kiểm phạm vi: không nạp thân lần gửi.
        let endpoint: Option<(Uuid,)> = read
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ID.eq(delivery_id))
            .select((DeliveryRow::ENDPOINT_ID,))
            .all()
            .await?
            .into_iter()
            .next();
        let (endpoint,) = endpoint.ok_or_else(|| delivery_not_found(delivery_id))?;
        let org: Option<(Option<Uuid>,)> = read
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(endpoint))
            .select((EndpointRow::ORG_ID,))
            .all()
            .await?
            .into_iter()
            .next();
        let (org,) = org.ok_or_else(|| delivery_not_found(delivery_id))?;
        visible(&read, tenant, principal, org, || delivery_not_found(delivery_id)).await?;
        read.find::<AttemptRow>()
            .filter(AttemptRow::DELIVERY_ID.eq(delivery_id))
            .page(AttemptRow::ID, page)
            .await
    }
}
