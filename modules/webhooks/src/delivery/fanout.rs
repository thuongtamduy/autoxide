//! Bộ nhận event (bước 1 ở [`super`]): mỗi event một lần gửi cho từng endpoint nhận nó, hay một lần gửi `skipped`
//! khi endpoint đang tắt.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::{STATUS_PENDING, STATUS_SKIPPED, body, enqueue};
use crate::entity::{DeliveryRow, EndpointRow};
use crate::scope::{Owners, Verdict};
use crate::service::{Endpoint, now};

/// Nhận mọi event, tạo lần gửi cho các endpoint muốn nó — **chỉ endpoint cùng khách với event**:
/// event của khách này không bao giờ tới địa chỉ của khách khác.
pub(crate) struct Fanout {
    /// Kiểm lại chủ của endpoint nhánh.
    pub owners: Arc<Owners>,
    /// Event `webhooks.endpoint_paused`.
    pub outbox: Outbox,
    /// `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`: endpoint tắt lâu hơn thì không ghi `skipped` nữa (không gửi lại được).
    pub keep_bodies_days: i64,
}

#[autoxide_kernel::async_trait]
impl EventHandler for Fanout {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Một câu đọc mỗi event: bảng endpoint nhỏ. `read_latest`: thấy mọi commit (không qua bản sao đọc) để
        // endpoint vừa tạo nhận ngay event kế tiếp, mà không lấy quyền ghi (SQLite: không giữ khoá ghi).
        let tenant = &event.tenant;
        // Endpoint tắt trước mốc này: lần gửi bị bỏ qua đã quá hạn gửi lại ngay khi ghi — không ghi gì, nên không đọc
        // chúng (lọc ngay trong câu đọc: dòng của endpoint tắt lâu không phải chuyển về và giải mã mỗi event; bảng
        // nhỏ nên không cần index trên `disabled_at`). Endpoint tắt
        // trong hạn vẫn đọc: event lẽ ra tới chúng được ghi `skipped` để gửi lại sau.
        let skips_since = now() - autoxide_kernel::time::Duration::from_days(self.keep_bodies_days);
        let rows = tenant
            .db()
            .read_latest()
            .find::<EndpointRow>()
            .filter(
                Cond::any()
                    .with(EndpointRow::DISABLED_AT.is_null())
                    .with(EndpointRow::DISABLED_AT.gte(Some(skips_since))),
            )
            .all()
            .await?;
        let mut targets = Vec::new();
        // Lỗi khi xét một endpoint (dòng hỏng, bộ xác thực / database lỗi tạm, endpoint vừa đổi lúc tạm dừng) không
        // chặn các endpoint khác: tạo lần gửi cho các endpoint đã xét xong, rồi báo lỗi để kernel giao lại event cho
        // bộ nhận này — lần sau xét lại endpoint lỗi; endpoint đã có lần gửi không bị tạo trùng (unique theo
        // event + endpoint). Không bao giờ gửi khi chưa chắc.
        let mut failed: Option<Error> = None;
        for row in rows {
            let id = row.id;
            let disabled = row.disabled_at.is_some();
            // Dòng endpoint đang tắt hỏng (không đọc được danh sách event / header): bỏ qua, không bắt event giao lại
            // mãi vì một endpoint không gửi gì. Endpoint đang bật thì vẫn báo lỗi (dưới đây): không bỏ lỡ lần gửi.
            let row = match (disabled, Endpoint::from_row(row)) {
                (_, Ok(endpoint)) => endpoint,
                (true, Err(error)) => {
                    tracing::warn!(endpoint = %id, error = %error, "a turned-off webhook endpoint cannot be read; no skipped delivery is recorded for it");
                    continue;
                }
                (false, Err(error)) => {
                    tracing::warn!(endpoint = %id, error = %error, "checking a webhook endpoint failed; the event is delivered again");
                    failed.get_or_insert(error);
                    continue;
                }
            };
            match self.decide(tenant, row, event, disabled).await {
                Ok(Some(endpoint)) => targets.push((endpoint, disabled)),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(endpoint = %id, error = %error, "checking a webhook endpoint failed; the event is delivered again");
                    failed.get_or_insert(error);
                }
            }
        }
        if !targets.is_empty() {
            let body = body(event)?;
            for (target, disabled) in targets {
                self.create(&target, event, &body, disabled).await?;
            }
        }
        if let Some(error) = failed {
            return Err(error);
        }
        Ok(())
    }
}

impl Fanout {
    /// Endpoint của dòng `row` có nhận `event` không (`Some`: gửi, hay ghi `skipped` khi endpoint đang tắt); tạm dừng
    /// endpoint đang bật khi người / credential đứng sau nó không còn được. Endpoint đang tắt mà chủ không còn được
    /// thấy event thì không ghi gì: lần gửi bị bỏ qua chỉ giữ event mà endpoint đã được nhận lúc đó.
    async fn decide(
        &self,
        tenant: &TenantContext,
        endpoint: Endpoint,
        event: &Delivered,
        disabled: bool,
    ) -> Result<Option<Endpoint>, Error> {
        if !endpoint.wants(&event.name) {
            return Ok(None);
        }
        let read = tenant.db().read();
        let verdict =
            self.owners.decide(&read, tenant, &endpoint, &event.name, event.org_id()).await?;
        match verdict {
            Verdict::Deliver => Ok(Some(endpoint)),
            Verdict::Skip | Verdict::Pause(_) if disabled => Ok(None),
            Verdict::Skip => Ok(None),
            Verdict::Pause(reason) => {
                self.pause(tenant, &endpoint, reason).await?;
                Ok(None)
            }
        }
    }

    /// Máy chủ tắt endpoint vì người / credential đứng sau nó không còn được (`reason`). Người vừa sửa / bật lại
    /// (thành chủ mới) thì báo lỗi để event được giao lại và xét lại với chủ mới.
    async fn pause(
        &self,
        tenant: &TenantContext,
        endpoint: &Endpoint,
        reason: &'static str,
    ) -> Result<(), Error> {
        if crate::health::pause(&self.outbox, tenant, endpoint, reason).await? {
            return Ok(());
        }
        Err(Error::internal(
            "a webhook endpoint changed while it was being paused; the event is delivered again",
        ))
    }

    async fn create(
        &self,
        target: &Endpoint,
        event: &Delivered,
        body: &str,
        disabled: bool,
    ) -> Result<(), Error> {
        let tenant = &event.tenant;
        let decided = Decided {
            event_org_id: event.org_id().map(|org| org.as_uuid()),
            endpoint_version: Some(target.updated_at),
        };
        let transaction = tenant.db().begin_write().await?;
        let written = if disabled {
            skip(&transaction, tenant, target.id, event, body, decided).await
        } else {
            queue(&transaction, tenant, target.id, event.id, &event.name, body, decided)
                .await
                .map(|_| ())
        };
        match written {
            Ok(()) => {
                transaction.commit().await?;
                if disabled {
                    metrics::counter!("webhooks_skipped_total").increment(1);
                }
                Ok(())
            }
            // Đã tạo ở lần giao trước của cùng event.
            Err(error) if is_unique_violation(&error) => transaction.rollback().await,
            Err(error) => Err(error),
        }
    }
}

/// Lần gửi được quyết định dựa trên gì (cột cùng tên của `webhooks_delivery`).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Decided {
    /// Nút của event; `None`: event không nêu nút.
    pub event_org_id: Option<Uuid>,
    /// `updated_at` của endpoint lúc quyết định.
    pub endpoint_version: Option<Timestamp>,
}

/// Ghi một lần gửi `pending` của event `event_id` tới endpoint `endpoint_id` và xếp job gửi nó, trên transaction của
/// người gọi. Lần gửi đã có (cùng endpoint, cùng event) thì lỗi unique (`is_unique_violation`).
pub(crate) async fn queue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    endpoint_id: Uuid,
    event_id: Uuid,
    event_name: &str,
    body: &str,
    decided: Decided,
) -> Result<DeliveryRow, Error> {
    let row = DeliveryRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        endpoint_id,
        event_id,
        event_name: event_name.to_owned(),
        body: body.to_owned(),
        status: STATUS_PENDING.to_owned(),
        attempts: 0,
        response_status: None,
        last_error: None,
        response_body: None,
        created_at: now(),
        last_attempt_at: None,
        delivered_at: None,
        retry_from: None,
        body_kept_since: None,
        event_org_id: decided.event_org_id,
        endpoint_version: decided.endpoint_version,
    };
    transaction.insert(row.clone()).exec().await?;
    enqueue(transaction, tenant, row.id).await?;
    Ok(row)
}

/// Lý do ghi ở lần gửi bị bỏ qua.
pub(crate) const SKIPPED_ERROR: &str = "not sent: the endpoint was turned off when the event happened; replay it once the endpoint is on";

/// Ghi lần gửi `skipped` của `event` tới endpoint đang tắt `endpoint_id` (không xếp job), trên transaction của người
/// gọi. Thân giữ như lần gửi đã xong (`body_kept_since`), để gửi lại được trong hạn giữ thân. Đã có thì lỗi unique.
async fn skip(
    transaction: &TenantTx,
    tenant: &TenantContext,
    endpoint_id: Uuid,
    event: &Delivered,
    body: &str,
    decided: Decided,
) -> Result<(), Error> {
    let moment = now();
    let row = DeliveryRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        endpoint_id,
        event_id: event.id,
        event_name: event.name.clone(),
        body: body.to_owned(),
        status: STATUS_SKIPPED.to_owned(),
        attempts: 0,
        response_status: None,
        last_error: Some(SKIPPED_ERROR.to_owned()),
        response_body: None,
        created_at: moment,
        last_attempt_at: None,
        delivered_at: None,
        retry_from: None,
        body_kept_since: Some(moment),
        event_org_id: decided.event_org_id,
        endpoint_version: decided.endpoint_version,
    };
    transaction.insert(row).exec().await?;
    Ok(())
}

/// Dùng trong `Arc<dyn …>`.
pub(crate) fn fanout(owners: Arc<Owners>, outbox: Outbox, keep_bodies_days: i64) -> Arc<Fanout> {
    Arc::new(Fanout { owners, outbox, keep_bodies_days })
}
