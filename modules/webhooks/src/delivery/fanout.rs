//! Bộ nhận event (bước 1 ở [`super`]): mỗi event một lần gửi cho từng endpoint nhận nó, hay một lần gửi `skipped`
//! khi endpoint đang tắt.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::{STATUS_PENDING, STATUS_SKIPPED, body, enqueue};
use crate::entity::{DeliveryRow, EndpointRow};
use crate::scope::{Owners, Verdict};
use crate::service::Endpoint;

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
        let skips_since =
            Timestamp::now() - autoxide_kernel::time::Duration::from_days(self.keep_bodies_days);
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
            // Mọi đích của event ghi chung transaction (theo lô [`WRITE_BATCH`]): một khách nhiều endpoint không thành
            // ngần ấy lần lấy quyền ghi (SQLite: một người ghi một lúc) cho mỗi event.
            for batch in targets.chunks(WRITE_BATCH) {
                self.create(batch, event, &body).await?;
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
        // `read_latest`: quyết định này dẫn tới một lần ghi (tạo lần gửi, hay tạm dừng endpoint) — bản sao đọc trễ
        // chưa thấy nút con vừa tạo hay quyền vừa cấp thì event bị bỏ qua mà không ai thử lại.
        let latest = tenant.db().read_latest();
        let verdict =
            self.owners.decide(&latest, tenant, &endpoint, &event.name, event.org_id()).await?;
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

    /// Ghi lần gửi (hay lần gửi `skipped` khi endpoint đang tắt) của `event` tới từng đích của `targets`, một
    /// transaction. Lần gửi đã có (lần giao trước của cùng event) thì bỏ qua đích đó.
    async fn create(
        &self,
        targets: &[(Endpoint, bool)],
        event: &Delivered,
        body: &str,
    ) -> Result<(), Error> {
        let tenant = &event.tenant;
        let transaction = tenant.db().begin_write().await?;
        let mut skipped = 0u64;
        for (target, disabled) in targets {
            let decided = Decided {
                event_org_id: event.org_id().map(|org| org.as_uuid()),
                endpoint_version: Some(target.updated_at),
            };
            if *disabled {
                if skip(&transaction, tenant, target.id, event, body, decided).await? {
                    skipped += 1;
                }
            } else {
                queue(&transaction, tenant, target.id, event.id, &event.name, body, decided)
                    .await?;
            }
        }
        transaction.commit().await?;
        if skipped > 0 {
            metrics::counter!("webhooks_skipped_total").increment(skipped);
        }
        Ok(())
    }
}

/// Số đích ghi chung một transaction: đủ lớn để khách nhiều endpoint ít lần lấy quyền ghi, đủ nhỏ để transaction
/// ghi vẫn ngắn.
const WRITE_BATCH: usize = 100;

/// Lần gửi được quyết định dựa trên gì (cột cùng tên của `webhooks_delivery`).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Decided {
    /// Nút của event; `None`: event không nêu nút.
    pub event_org_id: Option<Uuid>,
    /// `updated_at` của endpoint lúc quyết định.
    pub endpoint_version: Option<Timestamp>,
}

/// Ghi một lần gửi `pending` của event `event_id` tới endpoint `endpoint_id` và xếp job gửi nó, trên transaction của
/// người gọi. Lần gửi đã có (cùng endpoint, cùng event): không ghi gì, trả `None` (`ON CONFLICT DO NOTHING`, không
/// làm hỏng transaction của Postgres như một lỗi unique).
pub(crate) async fn queue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    endpoint_id: Uuid,
    event_id: Uuid,
    event_name: &str,
    body: &str,
    decided: Decided,
) -> Result<Option<DeliveryRow>, Error> {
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
        created_at: Timestamp::now(),
        last_attempt_at: None,
        delivered_at: None,
        retry_from: None,
        body_kept_since: None,
        event_org_id: decided.event_org_id,
        endpoint_version: decided.endpoint_version,
    };
    if !insert_new(transaction, row.clone()).await? {
        return Ok(None);
    }
    enqueue(transaction, tenant, row.id).await?;
    Ok(Some(row))
}

/// Ghi `row` nếu chưa có lần gửi cùng endpoint, cùng event (index unique `webhooks_delivery_endpoint_event_unique`);
/// `false`: đã có.
async fn insert_new(transaction: &TenantTx, row: DeliveryRow) -> Result<bool, Error> {
    let inserted = transaction
        .insert(row)
        .on_conflict_do_nothing([
            DeliveryRow::TENANT_ID.key(),
            DeliveryRow::ENDPOINT_ID.key(),
            DeliveryRow::EVENT_ID.key(),
        ])
        .exec()
        .await?;
    Ok(inserted == 1)
}

/// Lý do ghi ở lần gửi bị bỏ qua.
pub(crate) const SKIPPED_ERROR: &str = "not sent: the endpoint was turned off when the event happened; replay it once the endpoint is on";

/// Ghi lần gửi `skipped` của `event` tới endpoint đang tắt `endpoint_id` (không xếp job), trên transaction của người
/// gọi. Thân giữ như lần gửi đã xong (`body_kept_since`), để gửi lại được trong hạn giữ thân. Đã có thì `false`.
async fn skip(
    transaction: &TenantTx,
    tenant: &TenantContext,
    endpoint_id: Uuid,
    event: &Delivered,
    body: &str,
    decided: Decided,
) -> Result<bool, Error> {
    let moment = Timestamp::now();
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
    insert_new(transaction, row).await
}

/// Dùng trong `Arc<dyn …>`.
pub(crate) fn fanout(owners: Arc<Owners>, outbox: Outbox, keep_bodies_days: i64) -> Arc<Fanout> {
    Arc::new(Fanout { owners, outbox, keep_bodies_days })
}
