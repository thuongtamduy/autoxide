//! Gửi event tới các endpoint.
//!
//! 1. [`Fanout`] nhận mọi event (đăng ký `*`). Với mỗi endpoint đang bật muốn event đó — endpoint của một nhánh
//!    thì thêm điều kiện của `scope` (event trong nhánh, chủ còn quyền; không thì endpoint tạm dừng):
//!    ghi một dòng `webhooks_delivery` và đưa một job vào hàng đợi, cùng transaction.
//!    Event được giao lại thì index unique (endpoint, event) chặn bản trùng.
//! 2. [`Sender`] chạy job: POST thân đã dựng tới endpoint, ký theo Standard Webhooks.
//!    Bên nhận trả 2xx là xong; khác đi (hay quá giờ) thì job lỗi và job queue thử lại
//!    với backoff, tối đa [`MAX_ATTEMPTS`] lần — rồi lần gửi thành `failed`.
//! 3. [`Cleanup`] chạy mỗi ngày, xoá lần gửi cũ hơn [`KEEP_DELIVERIES_DAYS`] ngày.

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{Bounds, Queries as _, TenantKey, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Outbox};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{TenantContext, TenantSettings};
use autoxide_kernel::unstable::tenancy::sandbox::{
    HeldChannel, HeldMessage, HeldReason, hold_back, webhook_allowed,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{DeliveryRow, EndpointRow};
use crate::scope::{self, Owners, Verdict};
use crate::service::{Endpoint, now, snapshot};
use crate::signature;

/// Số lần thử gửi tối đa. Job queue chờ 2, 4, 8… giây trước lần thử kế (tối đa một giờ): 13 lần là chờ
/// 2 + 4 + … + 2048 + 3600 giây, khoảng 2 giờ 8 phút — "khoảng hai giờ" như tài liệu API và mô hình mối đe doạ
/// nói. 12 lần chỉ còn khoảng 68 phút.
pub(crate) const MAX_ATTEMPTS: i32 = 13;

/// Lần gửi được giữ để xem lại trong ngần này ngày.
pub(crate) const KEEP_DELIVERIES_DAYS: i64 = 30;

/// Số lần gửi xoá mỗi transaction của lịch dọn.
const CLEANUP_BATCH: u64 = 500;

/// Độ dài tối đa của lỗi được lưu.
const MAX_ERROR_LENGTH: usize = 500;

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

/// Nhận mọi event, tạo lần gửi cho các endpoint muốn nó — **chỉ endpoint cùng khách với event**
/// (bước 33): event của khách này không bao giờ tới địa chỉ của khách khác.
pub(crate) struct Fanout {
    pub jobs: JobQueue,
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
        let rows = tenant
            .db()
            .read_latest()
            .find::<EndpointRow>()
            .filter(EndpointRow::DISABLED_AT.is_null())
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
            match self.decide(tenant, row, event).await {
                Ok(Some(endpoint)) => targets.push(endpoint),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(endpoint = %id, error = %error, "checking a webhook endpoint failed; the event is delivered again");
                    failed.get_or_insert(error);
                }
            }
        }
        if !targets.is_empty() {
            let body = body(event)?;
            for target in targets {
                self.create(&target, event, &body).await?;
            }
        }
        if let Some(error) = failed {
            return Err(error);
        }
        Ok(())
    }
}

impl Fanout {
    /// Endpoint của dòng `row` có nhận `event` không (`Some`: gửi); tạm dừng endpoint khi người / credential đứng sau
    /// nó không còn được.
    async fn decide(
        &self,
        tenant: &TenantContext,
        row: EndpointRow,
        event: &Delivered,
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
            Verdict::Skip => Ok(None),
            Verdict::Pause(reason) => {
                self.pause(tenant, &endpoint, reason).await?;
                Ok(None)
            }
        }
    }

    /// Máy chủ tắt endpoint vì người / credential đứng sau nó không còn được (`reason`), cùng transaction với event
    /// `webhooks.endpoint_paused`. Chỉ khi endpoint chưa đổi từ lúc đọc: người vừa sửa / bật lại (thành chủ mới) thì
    /// báo lỗi để event được giao lại và xét lại với chủ mới.
    async fn pause(
        &self,
        tenant: &TenantContext,
        endpoint: &Endpoint,
        reason: &'static str,
    ) -> Result<(), Error> {
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        let paused = transaction
            .update::<EndpointRow>()
            .set(EndpointRow::DISABLED_AT, Some(now))
            .set(EndpointRow::PAUSED_REASON, Some(reason.to_owned()))
            .set(EndpointRow::UPDATED_AT, now)
            .filter(EndpointRow::ID.eq(endpoint.id))
            .filter(EndpointRow::DISABLED_AT.is_null())
            .filter(EndpointRow::UPDATED_AT.eq(endpoint.updated_at))
            .returning()
            .await?;
        let Some(after) = paused.into_iter().next() else {
            transaction.rollback().await?;
            return Err(Error::internal(
                "a webhook endpoint changed while it was being paused; the event is delivered again",
            ));
        };
        let after = Endpoint::from_row(after)?;
        let event =
            crate::events::EndpointPaused(Change::updated(snapshot(endpoint), snapshot(&after)));
        let subject = crate::events::endpoint_subject(endpoint.id);
        self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        transaction.commit().await?;
        tracing::warn!(endpoint_id = %endpoint.id, reason, "webhook endpoint paused: its owner can no longer receive its events");
        metrics::counter!("webhooks_paused_total").increment(1);
        Ok(())
    }

    async fn create(&self, target: &Endpoint, event: &Delivered, body: &str) -> Result<(), Error> {
        let tenant = &event.tenant;
        let transaction = tenant.db().begin_write().await?;
        let id = Uuid::now_v7();
        let row = DeliveryRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            endpoint_id: target.id,
            event_id: event.id,
            event_name: event.name.clone(),
            body: body.to_owned(),
            status: STATUS_PENDING.to_owned(),
            attempts: 0,
            response_status: None,
            last_error: None,
            created_at: now(),
            last_attempt_at: None,
            delivered_at: None,
        };
        match transaction.insert(row).exec().await {
            Ok(_) => {}
            // Đã tạo ở lần giao trước của cùng event.
            Err(error) if is_unique_violation(&error) => {
                transaction.rollback().await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        }
        let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
        self.jobs.enqueue(&transaction, tenant, &Send { delivery_id: id }, options).await?;
        transaction.commit().await?;
        Ok(())
    }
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

/// Chạy job gửi (job theo khách: database và secret của khách mang job).
pub(crate) struct Sender {
    pub secrets: autoxide_kernel::secret::SecretKey,
    pub client: reqwest::Client,
    /// `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS`.
    pub allow_private_networks: bool,
    /// Cài đặt theo khách: danh sách URL sandbox được gửi thật (`kernel.sandbox.webhook_urls`).
    pub settings: Arc<dyn TenantSettings>,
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
        }
        if row.status != STATUS_PENDING {
            return Ok(());
        }
        let Some(target) = target else {
            // Endpoint vừa bị xoá giữa hai câu đọc: lần gửi đã bị xoá theo, không còn gì để gửi hay ghi.
            return Ok(());
        };
        if target.disabled_at.is_some() {
            self.finish(tenant, &row, STATUS_FAILED, None, Some("the endpoint was disabled"))
                .await?;
            return Ok(());
        }

        // Địa chỉ là IP thì không qua bộ phân giải: kiểm ở đây (cấu hình có thể đã đổi từ
        // lúc tạo webhook). Không lành lại khi thử lại nên thôi luôn.
        let public =
            reqwest::Url::parse(&target.url).is_ok_and(|url| crate::network::is_public_host(&url));
        if !self.allow_private_networks && !public {
            let problem = format!("the address {}", crate::network::PRIVATE_ADDRESS);
            self.finish(tenant, &row, STATUS_FAILED, None, Some(&problem)).await?;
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
            self.finish(tenant, &row, STATUS_SANDBOXED, None, Some(problem)).await?;
            return Ok(());
        }

        let timestamp = now().as_unix_seconds();
        let message_id = row.id.to_string();
        let sealer = self.secrets.sealer().await?;
        let secret = sealer.open(
            tenant.id(),
            crate::service::SECRET_PURPOSE,
            &target.id.to_string(),
            &target.secret,
        )?;
        let secret = String::from_utf8(secret.to_vec())
            .map_err(|_| Error::internal("a stored webhook secret is not text"))?;
        let body = with_sandbox_flag(&row.body, tenant.is_sandbox());
        let signature = signature::sign(&secret, &message_id, timestamp, &body)?;
        // `traceparent` (không nằm trong phần ký của Standard Webhooks): bên nhận nối trace của họ vào lần gửi này.
        let mut request = autoxide_kernel::telemetry::propagate(self.client.post(&target.url))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header("webhook-id", &message_id)
            .header("webhook-timestamp", timestamp.to_string())
            .header("webhook-signature", signature);
        // Gửi từ sandbox (G15): bên nhận phân biệt được dữ liệu thử (vd thanh toán giả lập) với dữ liệu thật mà không
        // phải đoán từ URL. Header không nằm trong phần ký — chỉ để tiện lọc; điều đáng tin là trường `sandbox` của
        // thân (đã ký).
        if tenant.is_sandbox() {
            request = request.header(SANDBOX_HEADER, "true");
        }
        let sent = request.body(body).send().await;
        let last = job.attempt >= MAX_ATTEMPTS;
        match sent {
            Ok(response) if response.status().is_success() => {
                let status = i32::from(response.status().as_u16());
                self.finish(tenant, &row, STATUS_SUCCEEDED, Some(status), None).await?;
                metrics::counter!("webhooks_delivered_total").increment(1);
                Ok(())
            }
            Ok(response) => {
                let status = response.status();
                let problem = format!("the endpoint answered {status}");
                let outcome = if last { STATUS_FAILED } else { STATUS_PENDING };
                self.finish(
                    tenant,
                    &row,
                    outcome,
                    Some(i32::from(status.as_u16())),
                    Some(&problem),
                )
                .await?;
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
                self.finish(tenant, &row, outcome, None, Some(&problem)).await?;
                Err(failed(&problem, last))
            }
        }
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

impl Sender {
    /// Lần gửi hỏng hẳn `row` thành `pending` lại; `false` nếu nó không còn `failed`.
    async fn reopen(&self, tenant: &TenantContext, row: &DeliveryRow) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let reopened = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, STATUS_PENDING.to_owned())
            .filter(DeliveryRow::ID.eq(row.id))
            .filter(DeliveryRow::STATUS.eq(STATUS_FAILED.to_owned()))
            .exec()
            .await?;
        transaction.commit().await?;
        if reopened == 1 {
            tracing::info!(delivery_id = %row.id, "failed webhook delivery reopened by a job retry");
        }
        Ok(reopened == 1)
    }

    /// Ghi kết quả của một lần thử.
    async fn finish(
        &self,
        tenant: &TenantContext,
        row: &DeliveryRow,
        status: &str,
        response_status: Option<i32>,
        error: Option<&str>,
    ) -> Result<(), Error> {
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, status.to_owned())
            .adjust(DeliveryRow::ATTEMPTS, 1, Bounds::ANY)
            .set(DeliveryRow::RESPONSE_STATUS, response_status)
            .set(
                DeliveryRow::LAST_ERROR,
                error.map(|error| error.chars().take(MAX_ERROR_LENGTH).collect::<String>()),
            )
            .set(DeliveryRow::LAST_ATTEMPT_AT, Some(now));
        if status == STATUS_SUCCEEDED {
            update = update.set(DeliveryRow::DELIVERED_AT, Some(now));
        }
        update.filter(DeliveryRow::ID.eq(row.id)).exec().await?;
        transaction.commit().await?;
        if status == STATUS_FAILED {
            tracing::warn!(delivery_id = %row.id, endpoint_id = %row.endpoint_id, "webhook delivery failed for good");
            metrics::counter!("webhooks_failed_total").increment(1);
        }
        Ok(())
    }
}

fn failed(problem: &str, last: bool) -> Error {
    let next = if last { "giving up" } else { "will retry" };
    Error::internal(format!("webhook delivery: {problem}; {next}"))
}

/// Lỗi gửi, chỉ là một trong vài loại cố định: không kèm URL, không kèm chi tiết của lỗi.
fn describe(error: &reqwest::Error) -> String {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if current.is::<crate::network::PrivateAddress>() {
            return format!("the address {}", crate::network::PRIVATE_ADDRESS);
        }
        source = current.source();
    }
    if error.is_timeout() {
        "the endpoint did not answer in time".to_owned()
    } else if error.is_connect() {
        "could not connect to the endpoint (DNS, network or TLS)".to_owned()
    } else {
        "the request failed".to_owned()
    }
}

/// Xoá lần gửi cũ của mọi khách trên database job đang quét (index `_sweep_idx`).
pub(crate) struct Cleanup;

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let before = now() - autoxide_kernel::time::Duration::from_hours(24 * KEEP_DELIVERIES_DAYS);
        // Lần gửi `pending` (job còn chờ, vd module đang tắt) giữ lại; job bỏ cuộc thì `gave_up` đã đặt nó `failed`.
        // Xoá theo lô, mỗi lô một transaction ngắn: một câu xoá hàng triệu dòng giữ khoá ghi (SQLite: của cả
        // database) suốt lúc chạy.
        let all = job.all_tenants("webhook deliveries past retention, every tenant");
        let mut deleted = 0;
        loop {
            // `read_latest`: bản sao đọc trễ thì lô sau trả lại đúng các dòng vừa xoá, vòng lặp không dừng.
            let ids: Vec<(Uuid,)> = all
                .read_latest()
                .find::<DeliveryRow>()
                .filter(DeliveryRow::CREATED_AT.lt(before))
                .filter(DeliveryRow::STATUS.ne(STATUS_PENDING.to_owned()))
                .select((DeliveryRow::ID,))
                .limit(CLEANUP_BATCH)
                .all()
                .await?;
            if ids.is_empty() {
                break;
            }
            let transaction = all.begin_write().await?;
            deleted += transaction
                .delete::<DeliveryRow>()
                .filter(DeliveryRow::ID.is_in(ids.into_iter().map(|(id,)| id)))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        tracing::info!(deleted, "old webhook deliveries removed");
        Ok(())
    }
}

/// Dùng trong `Arc<dyn …>`.
pub(crate) fn fanout(owners: Owners, outbox: Outbox) -> Arc<Fanout> {
    Arc::new(Fanout { jobs: JobQueue::new("webhooks"), owners, outbox })
}

#[cfg(test)]
mod retry_window {
    /// Cửa sổ thử lại theo luật chờ của job queue (2^n giây, tối đa một giờ) không ngắn hơn hai giờ mà tài liệu hứa.
    #[test]
    fn thu_lai_khoang_hai_gio() {
        let waits: i64 = (1..super::MAX_ATTEMPTS).map(|attempt| (1i64 << attempt).min(3600)).sum();
        assert!((7200..3 * 3600).contains(&waits), "{waits} seconds");
    }
}
