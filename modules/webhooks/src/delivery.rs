//! Gửi event tới các endpoint.
//!
//! 1. [`Fanout`] nhận mọi event (đăng ký `*`). Với mỗi endpoint đang bật muốn event đó — endpoint của một nhánh
//!    thì thêm điều kiện của `scope` (event trong nhánh, chủ còn quyền; không thì endpoint tạm dừng):
//!    ghi một dòng `webhooks_delivery` và đưa một job vào hàng đợi, cùng transaction. Endpoint đang tắt (người tắt
//!    hay máy chủ tạm dừng) mà lẽ ra nhận event: ghi lần gửi `skipped`, không xếp job — bật lại rồi gửi lại được
//!    (`replay_skipped`) trong hạn giữ thân.
//!    Event được giao lại thì index unique (endpoint, event) chặn bản trùng.
//! 2. [`Sender`] chạy job: POST thân đã dựng tới endpoint, ký theo Standard Webhooks.
//!    Bên nhận trả 2xx là xong; khác đi (hay quá giờ) thì job lỗi và job queue thử lại
//!    với backoff, tối đa [`MAX_ATTEMPTS`] lần — rồi lần gửi thành `failed`. Trước khi gửi, lần gửi giữ một chỗ của
//!    endpoint và xét endpoint có đang chờ sau chuỗi lỗi không (`load`): một endpoint chậm / hỏng không giữ hết worker.
//! 3. `Cleanup` (`cleanup`) chạy mỗi ngày, xoá lần gửi cũ hơn [`KEEP_DELIVERIES_DAYS`] ngày và lịch sử lần thử quá
//!    hạn giữ.

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{Bounds, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{TenantContext, TenantSettings};
use autoxide_kernel::unstable::job::Deferred;
use autoxide_kernel::unstable::tenancy::sandbox::{
    HeldChannel, HeldMessage, HeldReason, hold_back, webhook_allowed,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{AttemptRow, DeliveryRow, EndpointRow};
use crate::scope::{self, Owners, Verdict};
use crate::service::{Endpoint, now};
use crate::signature;

/// Số lần thử gửi tối đa. Job queue chờ 2, 4, 8… giây (tối đa một giờ) trước lần thử kế, nhân hệ số ngẫu nhiên
/// 0,5–1: 50 lần là 49 lần chờ — 11 lần luỹ thừa rồi 38 lần một giờ, tổng danh nghĩa khoảng 39 giờ, thực tế trung bình
/// khoảng 29 giờ (từ 19 giờ rưỡi tới 39 giờ) — cỡ một ngày rưỡi như chuẩn ngành (Svix ~1,5 ngày, Stripe 3 ngày).
/// Tài liệu API và mô hình mối đe doạ nói "khoảng một ngày rưỡi".
pub(crate) const MAX_ATTEMPTS: i32 = 50;

/// Lần gửi được giữ để xem lại trong ngần này ngày.
pub(crate) const KEEP_DELIVERIES_DAYS: i64 = 30;

/// Độ dài tối đa của lỗi được lưu.
const MAX_ERROR_LENGTH: usize = 500;

/// Số byte đầu của thân phản hồi được lưu (như Svix / Stripe: đủ đọc thông báo lỗi của bên nhận).
pub(crate) const MAX_RESPONSE_BODY: usize = 2048;

pub(crate) const SEND_KIND: &str = "webhooks.send";
pub(crate) const CLEANUP_KIND: &str = "webhooks.cleanup";

/// Job gửi một lần gửi.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Send {
    pub delivery_id: Uuid,
}

impl Job for Send {
    const KIND: &'static str = SEND_KIND;
}

/// Nhận mọi event, tạo lần gửi cho các endpoint muốn nó — **chỉ endpoint cùng khách với event**:
/// event của khách này không bao giờ tới địa chỉ của khách khác.
pub(crate) struct Fanout {
    /// Kiểm lại chủ của endpoint nhánh.
    pub owners: Owners,
    /// Event `webhooks.endpoint_paused`.
    pub outbox: Outbox,
}

#[autoxide_kernel::async_trait]
impl EventHandler for Fanout {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Một câu đọc mỗi event: bảng endpoint nhỏ. `read_latest`: thấy mọi commit (không qua bản sao đọc) để
        // endpoint vừa tạo nhận ngay event kế tiếp, mà không lấy quyền ghi (SQLite: không giữ khoá ghi).
        let tenant = &event.tenant;
        // Cả endpoint đang tắt: event lẽ ra tới chúng được ghi `skipped` để gửi lại sau.
        let rows = tenant.db().read_latest().find::<EndpointRow>().all().await?;
        let mut targets = Vec::new();
        // Lỗi khi xét một endpoint (dòng hỏng, bộ xác thực / database lỗi tạm, endpoint vừa đổi lúc tạm dừng) không
        // chặn các endpoint khác: tạo lần gửi cho các endpoint đã xét xong, rồi báo lỗi để kernel giao lại event cho
        // bộ nhận này — lần sau xét lại endpoint lỗi; endpoint đã có lần gửi không bị tạo trùng (unique theo
        // event + endpoint). Không bao giờ gửi khi chưa chắc.
        let mut failed: Option<Error> = None;
        for row in rows {
            let id = row.id;
            let disabled = row.disabled_at.is_some();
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
        row: EndpointRow,
        event: &Delivered,
        disabled: bool,
    ) -> Result<Option<Endpoint>, Error> {
        let endpoint = Endpoint::from_row(row)?;
        if !endpoint.wants(&event.name) {
            return Ok(None);
        }
        let verdict = if scope::is_branch(tenant, endpoint.org_id) {
            self.owners.verdict(tenant, &endpoint, event).await?
        } else {
            self.owners.tenant_verdict(tenant, &endpoint, event).await?
        };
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
        let transaction = tenant.db().begin_write().await?;
        let written = if disabled {
            skip(&transaction, tenant, target.id, event, body).await
        } else {
            queue(&transaction, tenant, target.id, event.id, &event.name, body).await.map(|_| ())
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

/// Ghi một lần gửi `pending` của event `event_id` tới endpoint `endpoint_id` và xếp job gửi nó, trên transaction của
/// người gọi. Lần gửi đã có (cùng endpoint, cùng event) thì lỗi unique (`is_unique_violation`).
pub(crate) async fn queue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    endpoint_id: Uuid,
    event_id: Uuid,
    event_name: &str,
    body: &str,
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
    };
    transaction.insert(row).exec().await?;
    Ok(())
}

/// Xếp job gửi lần gửi `delivery_id`, trên transaction của người gọi.
pub(crate) async fn enqueue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    delivery_id: Uuid,
) -> Result<(), Error> {
    let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
    JobQueue::new("webhooks").enqueue(transaction, tenant, &Send { delivery_id }, options).await?;
    Ok(())
}

/// Thân request theo dạng khuyến nghị của Standard Webhooks: `type`, `timestamp`, `data`, thêm `sandbox` (kiểu ở
/// `payload`, cũng là schema khai trong phần `webhooks` của OpenAPI).
/// Không dựng được (không xảy ra với các kiểu này) thì báo lỗi để event được giao lại, không gửi thân rỗng.
pub(crate) fn body(event: &Delivered) -> Result<String, Error> {
    // Qua `Value`: khoá sắp theo tên, thân gửi đi ổn định từng byte.
    serde_json::to_value(crate::payload::WebhookEvent::of(event))
        .map(|value| value.to_string())
        .map_err(Error::internal)
}

/// Thân lưu trước khi có trường `sandbox` (lần giao cũ đang thử lại, hay được giao lại): thêm trường theo khách của lần
/// gửi trước khi ký, để mọi thân đã ký đều nói rõ có phải dữ liệu thử không. Thân đã có trường thì giữ nguyên từng byte.
pub(crate) fn with_sandbox_flag(body: &str, sandbox: bool) -> String {
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(mut map)) if !map.contains_key("sandbox") => {
            map.insert("sandbox".to_owned(), serde_json::Value::Bool(sandbox));
            serde_json::Value::Object(map).to_string()
        }
        _ => body.to_owned(),
    }
}

pub(crate) const STATUS_PENDING: &str = "pending";
pub(crate) const STATUS_SUCCEEDED: &str = "succeeded";
pub(crate) const STATUS_FAILED: &str = "failed";
/// Header đánh dấu lần gửi từ một sandbox (giá trị `true`); lần gửi từ khách thật không có header này.
pub(crate) const SANDBOX_HEADER: &str = "Autoxide-Sandbox";

/// Sandbox: URL không có trong `kernel.sandbox.webhook_urls` — giữ ở hộp thư giả, không gửi.
pub(crate) const STATUS_SANDBOXED: &str = "sandboxed";
/// Event xảy ra lúc endpoint đang tắt: không gửi, gửi lại được bằng `replay_skipped`.
pub(crate) const STATUS_SKIPPED: &str = "skipped";

/// Chạy job gửi (job theo khách: database và secret của khách mang job).
pub(crate) struct Sender {
    pub secrets: autoxide_kernel::secret::SecretKey,
    pub client: reqwest::Client,
    /// `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS`.
    pub allow_private_networks: bool,
    /// Cài đặt theo khách: danh sách URL sandbox được gửi thật (`kernel.sandbox.webhook_urls`).
    pub settings: Arc<dyn TenantSettings>,
    /// Event `webhooks.endpoint_paused` khi endpoint hỏng liên tục (`health`).
    pub outbox: Outbox,
    /// Giữ phần đầu thân phản hồi trong lịch sử gửi; tắt khi máy chủ cho gửi vào mạng riêng.
    pub keep_answers: bool,
    /// Giới hạn đồng thời mỗi endpoint (`load`).
    pub limits: crate::load::Limits,
}

impl Sender {
    /// HTTP client dùng chung: không theo chuyển hướng (địa chỉ đã kiểm là địa chỉ được
    /// gọi), giới hạn thời gian chờ, và — trừ khi cấu hình cho phép — chỉ kết nối tới IP
    /// public.
    pub(crate) fn client(
        timeout: Duration,
        allow_private_networks: bool,
    ) -> Result<reqwest::Client, Error> {
        autoxide_kernel::tls::install_crypto_provider();
        let mut builder = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            // Proxy của hệ thống sẽ tự phân giải tên, vượt qua bộ lọc: không dùng.
            .no_proxy()
            .user_agent(concat!("Autoxide-Webhooks/", env!("CARGO_PKG_VERSION")));
        if !allow_private_networks {
            builder = builder.dns_resolver(crate::network::PublicOnly);
        }
        builder.build().map_err(|error| Error::internal(format!("webhook HTTP client: {error}")))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for Sender {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let input: Send = serde_json::from_value(job.payload.clone())
            .map_err(|error| Error::internal(format!("webhook job payload: {error}")))?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a webhook job must belong to a tenant"))?;
        // `read_latest`: thấy ngay lần gửi vừa tạo (không qua bản sao đọc), không lấy quyền ghi. Hai câu riêng, không
        // cùng snapshot: endpoint bị xoá giữa hai câu (lần gửi bị xoá theo) thì câu sau trả `None` — bỏ qua như khi
        // không còn lần gửi (dưới đây).
        let db = tenant.db();
        let latest = db.read_latest();
        let row = latest
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ID.eq(input.delivery_id))
            .one()
            .await?;
        let target = match &row {
            Some(row) => {
                latest
                    .find::<EndpointRow>()
                    .filter(EndpointRow::ID.eq(row.endpoint_id))
                    .one()
                    .await?
            }
            None => None,
        };
        let Some(mut row) = row else {
            // Endpoint đã bị xoá (cùng lịch sử gửi): không còn gì để gửi.
            return Ok(());
        };
        // Lần gửi đã hỏng hẳn mà job chạy lại từ lần đầu: người vận hành vừa đưa job từ
        // dead-letter queue về (`autoxide jobs retry`) — mở lại lần gửi rồi gửi thật.
        // Lần đầu bình thường thì lần gửi luôn đang `pending`.
        if row.status == STATUS_FAILED && job.attempt == 1 && self.reopen(tenant, &row).await? {
            row.status = STATUS_PENDING.to_owned();
            row.retry_from = Some(now());
        }
        if row.status != STATUS_PENDING {
            return Ok(());
        }
        let Some(target) = target else {
            // Endpoint vừa bị xoá giữa hai câu đọc: lần gửi đã bị xoá theo, không còn gì để gửi hay ghi.
            return Ok(());
        };
        if target.disabled_at.is_some() {
            self.finish(
                tenant,
                &row,
                STATUS_FAILED,
                Answer::default(),
                Some("the endpoint was disabled"),
            )
            .await?;
            return Ok(());
        }

        // Địa chỉ là IP thì không qua bộ phân giải: kiểm ở đây (cấu hình có thể đã đổi từ
        // lúc tạo webhook). Không lành lại khi thử lại nên thôi luôn.
        let public =
            reqwest::Url::parse(&target.url).is_ok_and(|url| crate::network::is_public_host(&url));
        if !self.allow_private_networks && !public {
            let problem = format!("the address {}", crate::network::PRIVATE_ADDRESS);
            self.finish(tenant, &row, STATUS_FAILED, Answer::default(), Some(&problem)).await?;
            return Ok(());
        }

        // Sandbox: chỉ gửi tới URL có tiền tố khách cho phép; còn lại vào hộp thư giả.
        if !webhook_allowed(self.settings.as_ref(), tenant, &target.url).await? {
            let body = serde_json::from_str(&row.body).unwrap_or(serde_json::Value::Null);
            let held =
                HeldMessage::new(HeldChannel::Webhook, "webhooks", HeldReason::UrlNotAllowed)
                    .recipient(target.url.clone())
                    .subject(row.event_name.clone())
                    .body(body);
            hold_back(tenant, held).await?;
            let problem = "sandbox: the URL is not listed in kernel.sandbox.webhook_urls";
            self.finish(tenant, &row, STATUS_SANDBOXED, Answer::default(), Some(problem)).await?;
            return Ok(());
        }

        // Endpoint đang chờ sau chuỗi lỗi, hay hết chỗ gửi: hoãn (không giữ worker, không tính lần thử) — trừ khi lần
        // gửi đã quá cửa sổ thử, khi đó nó hỏng hẳn như lần gửi đã hết lần thử: hoãn không kéo dài lần gửi mãi.
        let moment = now();
        let waited = moment.since(row.retry_from.unwrap_or(row.created_at));
        if let Some(until) = crate::load::waiting(&target, moment) {
            if crate::load::window_over(waited) {
                return self.window_over(tenant, &row, target).await;
            }
            metrics::counter!("webhooks_deferred_total", "reason" => "backoff").increment(1);
            return Err(Deferred::until(crate::load::spread(until, moment)).into());
        }
        let Some(slot) = crate::load::acquire(tenant, target.id, self.limits).await? else {
            if crate::load::window_over(waited) {
                return self.window_over(tenant, &row, target).await;
            }
            metrics::counter!("webhooks_deferred_total", "reason" => "busy").increment(1);
            return Err(Deferred::by(crate::load::busy_wait(waited)).into());
        };
        let sent = self.send(job, tenant, &row, target).await;
        slot.release(tenant).await;
        sent
    }

    /// Job vào dead-letter queue mà lần gửi chưa kịp ghi kết quả (lỗi trước `finish`: secret không mở được, database
    /// lỗi; worker chết giữa chừng): lần gửi thành `failed`, để gửi lại được và để lịch dọn xoá nó — không kẹt
    /// `pending` mãi. Lỗi chi tiết chỉ vào log của máy chủ (như lỗi gửi), lịch sử gửi ghi một câu cố định.
    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Ok(input) = serde_json::from_value::<Send>(job.payload.clone()) else { return };
        let Some(tenant) = job.tenant.as_ref() else { return };
        let outcome = async {
            let transaction = tenant.db().begin_write().await?;
            let updated = transaction
                .update::<DeliveryRow>()
                .set(DeliveryRow::STATUS, STATUS_FAILED.to_owned())
                .set(DeliveryRow::LAST_ERROR, Some(GAVE_UP.to_owned()))
                .set(DeliveryRow::LAST_ATTEMPT_AT, Some(now()))
                .set(DeliveryRow::BODY_KEPT_SINCE, Some(now()))
                .filter(DeliveryRow::ID.eq(input.delivery_id))
                .filter(DeliveryRow::STATUS.eq(STATUS_PENDING.to_owned()))
                .exec()
                .await?;
            transaction.commit().await?;
            Ok::<u64, Error>(updated)
        }
        .await;
        match outcome {
            Ok(0) => {}
            Ok(_) => {
                tracing::warn!(delivery_id = %input.delivery_id, error, "webhook delivery gave up after an internal error");
                metrics::counter!("webhooks_failed_total").increment(1);
            }
            Err(failure) => {
                tracing::warn!(delivery_id = %input.delivery_id, error = %failure, "cannot mark a webhook delivery that gave up as failed");
            }
        }
    }
}

/// Lý do ghi vào lịch sử gửi khi job bỏ cuộc vì lỗi nội bộ (chi tiết ở log của máy chủ).
const GAVE_UP: &str = "the delivery stopped after an internal error; redeliver it";

/// Lý do ghi khi lần gửi hết cửa sổ thử trong lúc chờ endpoint (đang chờ sau chuỗi lỗi, hay hết chỗ gửi; `load`):
/// không gửi lần này.
const WINDOW_OVER: &str =
    "not sent: the retry window ended while the delivery waited for the endpoint; redeliver it";

impl Sender {
    /// Lần gửi `row` quá cửa sổ thử trong lúc chờ endpoint `target`: hỏng hẳn, không gửi.
    async fn window_over(
        &self,
        tenant: &TenantContext,
        row: &DeliveryRow,
        target: EndpointRow,
    ) -> Result<(), Error> {
        self.finish(tenant, row, STATUS_FAILED, Answer::default(), Some(WINDOW_OVER)).await?;
        let endpoint = Endpoint::from_row(target)?;
        crate::health::failed(&self.outbox, self.settings.as_ref(), tenant, &endpoint).await
    }

    /// Gửi lần gửi `row` tới `target` (đã giữ chỗ) và ghi kết quả.
    async fn send(
        &self,
        job: &JobContext,
        tenant: &TenantContext,
        row: &DeliveryRow,
        target: EndpointRow,
    ) -> Result<(), Error> {
        let now = now();
        let timestamp = now.as_unix_seconds();
        let message_id = row.id.to_string();
        let sealer = self.secrets.sealer().await?;
        let open = |sealed: &str| -> Result<String, Error> {
            let secret = sealer.open(
                tenant.id(),
                crate::service::SECRET_PURPOSE,
                &target.id.to_string(),
                sealed,
            )?;
            String::from_utf8(secret.to_vec())
                .map_err(|_| Error::internal("a stored webhook secret is not text"))
        };
        let mut secrets = vec![open(&target.secret)?];
        // Trong thời gian chồng sau khi xoay: ký kèm bằng secret cũ, bên nhận chưa đổi secret vẫn kiểm được.
        if let (Some(previous), Some(until)) =
            (&target.previous_secret, target.previous_secret_expires_at)
            && now < until
        {
            secrets.push(open(previous)?);
        }
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let body = with_sandbox_flag(&row.body, tenant.is_sandbox());
        let signature = signature::sign_all(&secrets, &message_id, timestamp, &body)?;
        // Header tuỳ biến của bên nhận trước, header của máy chủ sau: tên đã kiểm không trùng header hệ thống. Giá trị
        // (token) không bao giờ vào log.
        let extra = crate::headers::open(&sealer, tenant, target.id, target.headers.as_deref())?;
        let mut request = self.client.post(&target.url);
        for (name, value) in &extra {
            request = request.header(name.as_str(), value.as_str());
        }
        // `traceparent` (không nằm trong phần ký của Standard Webhooks): bên nhận nối trace của họ vào lần gửi này.
        let mut request = autoxide_kernel::telemetry::propagate(request)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header("webhook-id", &message_id)
            .header("webhook-timestamp", timestamp.to_string())
            .header("webhook-signature", signature);
        // Gửi từ sandbox: bên nhận phân biệt được dữ liệu thử (vd thanh toán giả lập) với dữ liệu thật mà không
        // phải đoán từ URL. Header không nằm trong phần ký — chỉ để tiện lọc; điều đáng tin là trường `sandbox` của
        // thân (đã ký).
        if tenant.is_sandbox() {
            request = request.header(SANDBOX_HEADER, "true");
        }
        let started = std::time::Instant::now();
        let sent = request.body(body).send().await;
        let last = job.attempt >= MAX_ATTEMPTS;
        let endpoint = Endpoint::from_row(target)?;
        match sent {
            Ok(response) => {
                let status = response.status();
                // Máy chủ cho gửi vào mạng riêng: không giữ thân phản hồi, để endpoint trỏ vào dịch vụ nội bộ không
                // thành cách đọc câu trả lời của dịch vụ đó (SSRF có đọc).
                let body = if self.keep_answers { read_body(response).await } else { None };
                // Thời gian chờ cũng là câu trả lời: không giữ khi gửi vào mạng riêng (đo được để dò dịch vụ nội bộ).
                let duration_ms = self.keep_answers.then(|| millis(started));
                let answer = Answer {
                    status: Some(i32::from(status.as_u16())),
                    body,
                    duration_ms,
                    sent: true,
                };
                if status.is_success() {
                    self.finish(tenant, row, STATUS_SUCCEEDED, answer, None).await?;
                    metrics::counter!("webhooks_delivered_total").increment(1);
                    return Ok(());
                }
                let problem = format!("the endpoint answered {status}");
                let outcome = if last { STATUS_FAILED } else { STATUS_PENDING };
                self.finish(tenant, row, outcome, answer, Some(&problem)).await?;
                if last {
                    crate::health::failed(&self.outbox, self.settings.as_ref(), tenant, &endpoint)
                        .await?;
                }
                Err(failed(&problem, last))
            }
            Err(error) => {
                // Lý do chi tiết (chuỗi lỗi của reqwest) chỉ vào log của máy chủ, không vào
                // lịch sử gửi mà API trả ra: nó giúp dò cổng và máy trong mạng. Không
                // ghi URL (có thể chứa token trong query).
                let detail = std::error::Error::source(&error).map(ToString::to_string);
                tracing::warn!(delivery_id = %row.id, detail, "webhook request failed");
                let problem = describe(&error);
                let outcome = if last { STATUS_FAILED } else { STATUS_PENDING };
                let duration_ms = self.keep_answers.then(|| millis(started));
                // Địa chỉ riêng bị bộ phân giải chặn: request không rời máy, không tính vào chuỗi lỗi của endpoint.
                let sent = !refused_private(&error);
                let answer = Answer { duration_ms, sent, ..Answer::default() };
                self.finish(tenant, row, outcome, answer, Some(&problem)).await?;
                if last {
                    crate::health::failed(&self.outbox, self.settings.as_ref(), tenant, &endpoint)
                        .await?;
                }
                Err(failed(&problem, last))
            }
        }
    }

    /// Lần gửi hỏng hẳn `row` thành `pending` lại; `false` nếu nó không còn `failed`.
    async fn reopen(&self, tenant: &TenantContext, row: &DeliveryRow) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let reopened = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, STATUS_PENDING.to_owned())
            .set(DeliveryRow::RETRY_FROM, Some(now()))
            .set(DeliveryRow::BODY_KEPT_SINCE, None)
            .filter(DeliveryRow::ID.eq(row.id))
            .filter(DeliveryRow::STATUS.eq(STATUS_FAILED.to_owned()))
            // Thân đã bị xoá (quá hạn giữ): không còn gì để gửi.
            .filter(DeliveryRow::BODY.ne(String::new()))
            .exec()
            .await?;
        transaction.commit().await?;
        if reopened == 1 {
            tracing::info!(delivery_id = %row.id, "failed webhook delivery reopened by a job retry");
        }
        Ok(reopened == 1)
    }

    /// Ghi kết quả của một lần thử, cùng dòng lịch sử của lần thử đó (`webhooks_attempt`), một transaction.
    async fn finish(
        &self,
        tenant: &TenantContext,
        row: &DeliveryRow,
        status: &str,
        answer: Answer,
        error: Option<&str>,
    ) -> Result<(), Error> {
        let now = now();
        let error = error.map(|error| error.chars().take(MAX_ERROR_LENGTH).collect::<String>());
        let sent = answer.sent;
        let transaction = tenant.db().begin_write().await?;
        // Dòng endpoint trước dòng lần gửi: cùng thứ tự khoá với lệnh xoá endpoint (endpoint rồi lần gửi theo
        // `ON DELETE CASCADE`), để Postgres không có vòng chờ khoá giữa hai bên.
        if status == STATUS_SUCCEEDED {
            // Endpoint hết "đang hỏng" (`health`): luôn ghi theo database, không theo bản đọc trước khi gửi.
            transaction
                .update::<EndpointRow>()
                .set(EndpointRow::FAILING_SINCE, None)
                .filter(EndpointRow::ID.eq(row.endpoint_id))
                .filter(EndpointRow::FAILING_SINCE.is_not_null())
                .exec()
                .await?;
            crate::load::succeeded(&transaction, row.endpoint_id).await?;
        } else if sent {
            // Bên nhận trả lỗi / không trả lời: chuỗi lỗi của endpoint dài thêm (lần không gửi thì không tính).
            crate::load::failed(&transaction, row.endpoint_id, now).await?;
        }
        let mut update = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, status.to_owned())
            .adjust(DeliveryRow::ATTEMPTS, 1, Bounds::ANY)
            .set(DeliveryRow::RESPONSE_STATUS, answer.status)
            .set(DeliveryRow::RESPONSE_BODY, answer.body)
            .set(DeliveryRow::LAST_ERROR, error.clone())
            .set(DeliveryRow::LAST_ATTEMPT_AT, Some(now));
        if status == STATUS_SUCCEEDED {
            update = update.set(DeliveryRow::DELIVERED_AT, Some(now));
        }
        if status != STATUS_PENDING {
            // Lần gửi đã xong: thân chỉ còn giữ ít ngày (`cleanup`).
            update = update.set(DeliveryRow::BODY_KEPT_SINCE, Some(now));
        }
        // `RETURNING`: số thứ tự của lần thử là `attempts` sau khi cộng, đúng cả khi hai job cùng chạy.
        let updated = update.filter(DeliveryRow::ID.eq(row.id)).returning().await?;
        if let Some(after) = updated.first() {
            let attempt = AttemptRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                delivery_id: row.id,
                attempt: after.attempts,
                attempted_at: now,
                response_status: answer.status,
                duration_ms: answer.duration_ms,
                error,
            };
            transaction.insert(attempt).exec().await?;
        }
        transaction.commit().await?;
        if status == STATUS_FAILED {
            tracing::warn!(delivery_id = %row.id, endpoint_id = %row.endpoint_id, "webhook delivery failed for good");
            metrics::counter!("webhooks_failed_total").increment(1);
        }
        Ok(())
    }
}

/// Câu trả lời của bên nhận cho một lần thử; mặc định: không có (không kết nối được, hay chưa gửi).
#[derive(Default)]
struct Answer {
    status: Option<i32>,
    body: Option<String>,
    /// Từ lúc gửi tới lúc đọc xong câu trả lời (hay lỗi); `None`: không gửi.
    duration_ms: Option<i32>,
    /// Đã gửi request tới bên nhận (lần thử tính vào chuỗi lỗi / thành công của endpoint, `load`).
    sent: bool,
}

/// Mili giây từ `started`, chặn ở `i32::MAX` (cột `integer`).
fn millis(started: std::time::Instant) -> i32 {
    i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX)
}

/// Phần đầu thân phản hồi, tối đa [`MAX_RESPONSE_BODY`] byte, đọc từng khúc và dừng khi đủ: bên nhận trả thân rất
/// lớn cũng không làm đầy bộ nhớ. Thân rỗng hay đọc lỗi: `None`. Byte không phải UTF-8 thành `�`.
async fn read_body(mut response: reqwest::Response) -> Option<String> {
    let mut bytes = Vec::new();
    while bytes.len() < MAX_RESPONSE_BODY {
        match response.chunk().await {
            Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
            Ok(None) | Err(_) => break,
        }
    }
    bytes.truncate(MAX_RESPONSE_BODY);
    if bytes.is_empty() {
        return None;
    }
    // Cắt giữa một ký tự nhiều byte: `from_utf8_lossy` thay phần dư bằng `�`, không lỗi. Ký tự NUL thành `�`: cột
    // `TEXT` của Postgres từ chối U+0000 (SQLite nhận) — thân nhị phân không được làm hỏng việc ghi kết quả.
    Some(String::from_utf8_lossy(&bytes).replace('\0', "\u{FFFD}"))
}

fn failed(problem: &str, last: bool) -> Error {
    let next = if last { "giving up" } else { "will retry" };
    Error::internal(format!("webhook delivery: {problem}; {next}"))
}

/// Lỗi gửi, chỉ là một trong vài loại cố định: không kèm URL, không kèm chi tiết của lỗi.
fn describe(error: &reqwest::Error) -> String {
    if refused_private(error) {
        return format!("the address {}", crate::network::PRIVATE_ADDRESS);
    }
    if error.is_timeout() {
        "the endpoint did not answer in time".to_owned()
    } else if error.is_connect() {
        "could not connect to the endpoint (DNS, network or TLS)".to_owned()
    } else {
        "the request failed".to_owned()
    }
}

/// Bộ phân giải đã từ chối địa chỉ (mạng riêng): không kết nối tới đâu.
fn refused_private(error: &reqwest::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if current.is::<crate::network::PrivateAddress>() {
            return true;
        }
        source = current.source();
    }
    false
}

/// Dùng trong `Arc<dyn …>`.
pub(crate) fn fanout(owners: Owners, outbox: Outbox) -> Arc<Fanout> {
    Arc::new(Fanout { owners, outbox })
}

#[cfg(test)]
mod retry_window {
    /// Cửa sổ thử lại theo luật chờ của job queue (2^n giây, tối đa một giờ, nhân 0,5–1): trung bình cỡ một ngày,
    /// ngay cả khi mọi hệ số ngẫu nhiên ở mức thấp nhất vẫn trên 18 giờ.
    #[test]
    fn thu_lai_khoang_mot_ngay_ruoi() {
        let waits: i64 = (1..super::MAX_ATTEMPTS).map(|attempt| (1i64 << attempt).min(3600)).sum();
        assert!((36 * 3600..48 * 3600).contains(&waits), "{waits} seconds");
        assert!(waits / 2 > 18 * 3600, "{waits} seconds");
    }
}
