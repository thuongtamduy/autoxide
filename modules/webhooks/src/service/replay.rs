//! Gửi lại các lần gửi bị bỏ qua (`skipped`) của một endpoint: event xảy ra lúc endpoint đang tắt (người tắt hay máy
//! chủ tạm dừng) được ghi lại mà không gửi; bật endpoint lên rồi gửi lại chúng, trong hạn giữ thân.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::deliveries::{ID_CLOCK_SLACK, RECOVER_BATCH, RECOVERS_PER_HOUR, first_id_at, throttle};
use super::{Recovered, WebhookService, endpoint_disabled, endpoint_not_found, visible};
use crate::delivery::{STATUS_PENDING, STATUS_SKIPPED};
use crate::entity::{DeliveryRow, EndpointRow};
use crate::events::{self, Recovery};
use crate::permissions::WEBHOOKS_MANAGE;
use crate::scope;

impl WebhookService {
    /// Xếp gửi lại các lần gửi bị bỏ qua của endpoint `id` còn trong hạn giữ thân, cũ trước, tối đa [`RECOVER_BATCH`]
    /// mỗi lời gọi (`more`: gọi lại). Mỗi lần gửi được mở lại đúng một lần (cập nhật có điều kiện trên trạng thái):
    /// gọi lại, hay hai lời gọi cùng lúc, không tạo lần gửi trùng. Đếm chung lượt với `recover` (cùng địa chỉ).
    /// Đòi phiên vừa xác nhận lại: gửi dữ liệu (có thể là dữ liệu cá nhân) ra ngoài hàng loạt.
    pub(crate) async fn replay_skipped(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Recovered, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        principal.require_fresh(&WEBHOOKS_MANAGE)?;
        // Người không quản lý endpoint này không làm cạn lượt của người khác: kiểm phạm vi trước khi đếm (kiểm lại
        // trong transaction).
        let url = self.check_manages(tenant, principal, id).await?;
        throttle(tenant, "recover", &url, RECOVERS_PER_HOUR, std::time::Duration::from_secs(3600))
            .await?;
        let transaction = tenant.db().begin_write().await?;
        let endpoint = transaction
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, endpoint.org_id, || endpoint_not_found(id))
            .await?;
        principal
            .require_write_at(
                &transaction,
                &WEBHOOKS_MANAGE,
                scope::target(tenant, endpoint.org_id),
            )
            .await?;
        if endpoint.disabled_at.is_some() {
            transaction.rollback().await?;
            return Err(endpoint_disabled(id));
        }
        // Chỉ lần gửi còn thân: `body_kept_since` trong hạn (thân đã xoá thì cột `NULL`).
        let since = Timestamp::now() - Duration::from_days(self.keep_bodies_days);
        let limit = u64::try_from(RECOVER_BATCH).unwrap_or(u64::MAX).saturating_add(1);
        let mut ids: Vec<(Uuid,)> = transaction
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ENDPOINT_ID.eq(id))
            .filter(DeliveryRow::STATUS.eq(STATUS_SKIPPED.to_owned()))
            .filter(DeliveryRow::BODY_KEPT_SINCE.gte(Some(since)))
            // Lần gửi bị bỏ qua giữ thân từ lúc tạo: cận `id` (UUIDv7) để index `(…, status, id)` chỉ đọc từ mốc đó,
            // không quét lần gửi cũ trong transaction ghi.
            .filter(DeliveryRow::ID.gte(first_id_at(since - ID_CLOCK_SLACK)))
            .order_asc(DeliveryRow::ID)
            .select((DeliveryRow::ID,))
            .limit(limit)
            .all()
            .await?;
        let more = ids.len() > RECOVER_BATCH;
        ids.truncate(RECOVER_BATCH);
        if ids.is_empty() {
            transaction.rollback().await?;
            return Ok(Recovered { queued: 0, more: false });
        }
        // `RETURNING`: chỉ xếp job cho lần gửi thật sự được mở lại. Postgres: lời gọi cùng lúc chờ khoá dòng rồi xét lại
        // điều kiện `skipped` — dòng đã mở lại không khớp nữa; SQLite: transaction ghi nối tiếp.
        let reopened = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, STATUS_PENDING.to_owned())
            .set(DeliveryRow::RETRY_FROM, Some(Timestamp::now()))
            .set(DeliveryRow::BODY_KEPT_SINCE, None)
            .set(DeliveryRow::LAST_ERROR, None)
            .filter(DeliveryRow::ID.is_in(ids.into_iter().map(|(id,)| id)))
            .filter(DeliveryRow::STATUS.eq(STATUS_SKIPPED.to_owned()))
            .filter(DeliveryRow::BODY_KEPT_SINCE.gte(Some(since)))
            .returning()
            .await?;
        for row in &reopened {
            crate::delivery::enqueue(&transaction, tenant, row.id).await?;
        }
        let queued = u32::try_from(reopened.len()).unwrap_or(u32::MAX);
        let event = events::DeliveriesRecovered(Change::created(Recovery {
            endpoint_id: id,
            status: STATUS_SKIPPED.to_owned(),
            since,
            queued,
            org_id: endpoint.org_id,
        }));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::endpoint_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(endpoint_id = %id, queued, more, "skipped webhook deliveries replayed");
        Ok(Recovered { queued, more })
    }
}
