//! Gửi event tới các endpoint.
//!
//! 1. [`Fanout`](fanout::Fanout) nhận mọi event (đăng ký `*`). Với mỗi endpoint đang bật muốn event đó — endpoint của
//!    một nhánh thì thêm điều kiện của `scope` (event trong nhánh, chủ còn quyền; không thì endpoint tạm dừng):
//!    ghi một dòng `webhooks_delivery` và đưa một job vào hàng đợi, cùng transaction. Endpoint đang tắt (người tắt
//!    hay máy chủ tạm dừng, chưa quá hạn giữ thân kể từ lúc tắt) mà lẽ ra nhận event: ghi lần gửi `skipped`, không
//!    xếp job — bật lại rồi gửi lại được (`replay_skipped`) trong hạn giữ thân. Mỗi lần gửi ghi kèm nút của event và
//!    phiên bản endpoint đã quyết định nó.
//!    Event được giao lại thì index unique (endpoint, event) chặn bản trùng.
//! 2. [`Sender`] chạy job: POST thân đã dựng tới endpoint, ký theo Standard Webhooks.
//!    Bên nhận trả 2xx là xong; khác đi (hay quá giờ) thì job lỗi và job queue thử lại
//!    với backoff, tối đa [`MAX_ATTEMPTS`] lần — rồi lần gửi thành `failed`. Trước khi gửi, lần gửi giữ một chỗ của
//!    endpoint và xét endpoint có đang chờ sau chuỗi lỗi không (`load`): một endpoint chậm / hỏng không giữ hết worker.
//!    Endpoint đã đổi từ lúc ghi lần gửi (người khác nhận làm chủ, đổi event, bật lại): xét lại với chủ và danh sách
//!    event HIỆN TẠI trước khi gửi; không còn được nhận thì lần gửi thành `failed`, không gửi.
//! 3. `Cleanup` (`cleanup`) chạy mỗi ngày, xoá lần gửi cũ hơn [`KEEP_DELIVERIES_DAYS`] ngày và lịch sử lần thử quá
//!    hạn giữ.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{Bounds, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, Outbox};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{TenantContext, TenantSettings};
use autoxide_kernel::unstable::event::PayloadReaders;
use autoxide_kernel::unstable::job::Deferred;
use autoxide_kernel::unstable::tenancy::sandbox::{
    HeldChannel, HeldMessage, HeldReason, hold_back, webhook_allowed,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{AttemptRow, DeliveryRow, EndpointRow};
use crate::scope::{Owners, Verdict};
use crate::service::Endpoint;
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

mod fanout;

#[cfg(test)]
pub(crate) use fanout::Fanout;
pub(crate) use fanout::{Decided, fanout, queue};
// Lệnh gieo dữ liệu đo ghi lần gửi `skipped` đúng như bộ nhận ghi.
#[cfg(any(test, feature = "bench-seed"))]
pub(crate) use fanout::SKIPPED_ERROR;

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
    /// `AUTOXIDE_WEBHOOKS_ALLOW_HTTP`: kiểm lại lúc gửi (endpoint `http://` lưu khi còn cho phép).
    pub allow_http: bool,
    /// Cài đặt theo khách: danh sách URL sandbox được gửi thật (`kernel.sandbox.webhook_urls`).
    pub settings: Arc<dyn TenantSettings>,
    /// Event `webhooks.endpoint_paused` khi endpoint hỏng liên tục (`health`).
    pub outbox: Outbox,
    /// Giữ phần đầu thân phản hồi trong lịch sử gửi; tắt khi máy chủ cho gửi vào mạng riêng.
    pub keep_answers: bool,
    /// Giới hạn đồng thời mỗi endpoint (`load`).
    pub limits: crate::load::Limits,
    /// Xét lại chủ của endpoint đã đổi từ lúc ghi lần gửi (chung với `Fanout`).
    pub owners: Arc<Owners>,
}

impl Sender {
    /// HTTP client dùng chung: không theo chuyển hướng (địa chỉ đã kiểm là địa chỉ được
    /// gọi), giới hạn thời gian chờ, và — trừ khi cấu hình cho phép — chỉ kết nối tới IP
    /// public.
    pub(crate) fn client(
        timeout: Duration,
        allow_private_networks: bool,
    ) -> Result<reqwest::Client, Error> {
        autoxide_kernel::unstable::tls::install_crypto_provider();
        let mut builder = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            // Proxy của hệ thống sẽ tự phân giải tên, vượt qua bộ lọc: không dùng.
            .no_proxy()
            .user_agent(concat!("Autoxide-Webhooks/", env!("CARGO_PKG_VERSION")));
        if !allow_private_networks {
            builder = builder.dns_resolver(crate::network::PublicOnly);
            // Lớp thứ hai: kiểm địa chỉ THẬT của kết nối trước khi gửi byte nào. Resolver không chạy khi host là IP viết
            // thẳng; URL như vậy đã bị chặn lúc lưu, nhưng lớp này không dựa vào lần kiểm đó (endpoint cũ, cấu hình
            // đổi, cách viết IP lạ) — như client của kernel cho địa chỉ khách chọn.
            builder = builder.connector_layer(crate::network::PublicPeer);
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
            row.retry_from = Some(Timestamp::now());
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

        // Endpoint đã đổi từ lúc lần gửi được quyết định (gửi lại, gửi lại cả loạt, lần thử sau một lần sửa): chủ và
        // danh sách event HIỆN TẠI phải còn nhận event này — không thì người vừa nhận endpoint (địa chỉ của họ) không
        // nhận được event mà chính họ không được thấy.
        if let Some(reason) = self.unwanted(tenant, &row, &target).await? {
            self.finish(tenant, &row, STATUS_FAILED, Answer::default(), Some(reason)).await?;
            metrics::counter!("webhooks_not_wanted_total").increment(1);
            return Ok(());
        }

        // `http://` lưu khi máy chủ còn cho phép, rồi cấu hình tắt: không gửi bản rõ qua mạng. Không lành khi thử lại
        // (chỉ đổi URL hay cấu hình mới hết) nên endpoint tạm dừng (`insecure_url`: người quản trị thấy lý do trên
        // endpoint, các event sau thành `skipped`) rồi lần gửi hỏng hẳn ngay, không thử lại. Tạm dừng TRƯỚC khi ghi
        // `failed`: tạm dừng lỗi thì job thử lại khi lần gửi còn `pending`, không bỏ sót việc tắt endpoint. Kiểm trước
        // luật mạng riêng: địa chỉ `http://` trong mạng riêng cũng báo lý do này.
        let secure = reqwest::Url::parse(&target.url).is_ok_and(|url| url.scheme() == "https");
        if !self.allow_http && !secure {
            let endpoint = Endpoint::from_row(target)?;
            crate::health::pause(&self.outbox, tenant, &endpoint, crate::health::INSECURE_URL)
                .await?;
            self.finish(tenant, &row, STATUS_FAILED, Answer::default(), Some(INSECURE_URL)).await?;
            metrics::counter!("webhooks_insecure_url_total").increment(1);
            return Ok(());
        }

        // Địa chỉ là IP thì không qua bộ phân giải: kiểm ở đây (cấu hình có thể đã đổi từ
        // lúc tạo webhook). Không lành lại khi thử lại nên thôi luôn.
        let public =
            reqwest::Url::parse(&target.url).is_ok_and(|url| crate::network::is_public_host(&url));
        if !self.allow_private_networks && !public {
            let problem = format!("the address {}", crate::network::PRIVATE_ADDRESS);
            return self.refused(tenant, &row, &Endpoint::from_row(target)?, &problem).await;
        }

        // Sandbox: chỉ gửi tới URL có tiền tố khách cho phép; còn lại vào hộp thư giả.
        if !webhook_allowed(self.settings.as_ref(), tenant, &target.url).await? {
            // Hộp thư giả đọc bằng quyền khác (`kernel.sandboxes.read`): thân có thể mang dữ liệu cá nhân thì chỉ chỉ tới
            // lần gửi, nơi thân được che theo quyền của người đọc.
            let open = row.event_name == crate::service::TEST_EVENT
                || self.owners.catalog.payload_readers(&row.event_name) == PayloadReaders::All;
            let body = if open {
                serde_json::from_str(&row.body).unwrap_or(serde_json::Value::Null)
            } else {
                serde_json::json!({ "delivery_id": row.id })
            };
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
        let moment = Timestamp::now();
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
                .set(DeliveryRow::LAST_ATTEMPT_AT, Some(Timestamp::now()))
                .set(DeliveryRow::BODY_KEPT_SINCE, Some(Timestamp::now()))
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

/// Lý do ghi vào lịch sử gửi khi bên nhận trả 410 Gone (endpoint tạm dừng, `endpoint_gone`).
pub(crate) const GONE: &str = "endpoint_gone: the endpoint answered 410 Gone; the server turned it off and does not \
                               retry. Turn it on again once the address takes deliveries";

/// Lý do ghi vào lịch sử gửi khi địa chỉ là `http://` mà máy chủ không còn cho phép (endpoint tạm dừng, `insecure_url`).
pub(crate) const INSECURE_URL: &str = "insecure_url: not sent: the URL starts with `http://` and the server no \
     longer allows it (`AUTOXIDE_WEBHOOKS_ALLOW_HTTP` is off), so the server turns the endpoint off. Set an \
     `https://` URL while turning it on (custom headers must be set again for the new address), then send what was \
     missed with `POST /api/v1/webhooks/{id}/recover` and `POST /api/v1/webhooks/{id}/replay-skipped`";

/// Lý do ghi vào lịch sử gửi khi job bỏ cuộc vì lỗi nội bộ (chi tiết ở log của máy chủ).
const GAVE_UP: &str = "the delivery stopped after an internal error; redeliver it";

/// Lý do ghi khi endpoint đã đổi và chủ / danh sách event hiện tại không còn nhận event của lần gửi.
pub(crate) const NOT_WANTED: &str = "not sent: the endpoint changed since this delivery was recorded, and its current events or owner no longer cover this event";

/// Lý do ghi khi không module nào đang chạy khai event của lần gửi: không xét được ai được nhận nó.
pub(crate) const NOT_DECLARED: &str = "not sent: no running module declares this event (its module is turned off), so who may receive it is unknown; redeliver it once the module runs again";

/// Lý do ghi khi lần gửi hết cửa sổ thử trong lúc chờ endpoint (đang chờ sau chuỗi lỗi, hay hết chỗ gửi; `load`):
/// không gửi lần này.
const WINDOW_OVER: &str =
    "not sent: the retry window ended while the delivery waited for the endpoint; redeliver it";

impl Sender {
    /// Vì sao endpoint `target` không còn nhận lần gửi `row` (`None`: còn nhận). Lần gửi tự động (chưa ai gửi lại / mở lại: `retry_from` NULL)
    /// mà endpoint không đổi từ lúc lần gửi được quyết định (cùng `updated_at`) thì quyết định lúc đó còn đúng —
    /// không tra gì thêm (đường nóng). Còn lại — endpoint đã đổi, hay lần gửi được mở lại bằng tay (gửi lại, gửi lại
    /// cả loạt, gửi lại lần bỏ qua, đưa job về từ dead-letter: chủ có thể đã mất quyền từ lúc ghi) — xét lại: event
    /// phải còn trong danh sách của endpoint và chủ hiện tại phải được nhận nó (`Owners::decide`, đọc bản mới nhất).
    /// Lần gửi thử (`webhooks.test`, không mang dữ liệu) luôn được.
    ///
    /// Giới hạn trong lúc nâng cấp dần (dòng ghi trước khi có cột `endpoint_version` / `event_org_id`, hay do máy chủ
    /// bản cũ ghi): coi là không đổi khi endpoint không sửa sau `created_at` — đồng hồ hai máy chủ lệch nhau thì phép
    /// so này có thể sai trong cỡ độ lệch đó; endpoint nhánh không biết nút của event thì không gửi (verdict `Skip`).
    async fn unwanted(
        &self,
        tenant: &TenantContext,
        row: &DeliveryRow,
        target: &EndpointRow,
    ) -> Result<Option<&'static str>, Error> {
        let unchanged = match row.endpoint_version {
            Some(version) => version == target.updated_at,
            None => target.updated_at <= row.created_at,
        };
        let by_hand = row.retry_from.is_some();
        if (unchanged && !by_hand) || row.event_name == crate::service::TEST_EVENT {
            return Ok(None);
        }
        let endpoint = Endpoint::from_row(target.clone())?;
        if !endpoint.wants(&row.event_name) {
            return Ok(Some(NOT_WANTED));
        }
        // Event không module nào còn khai (module của nó đã tắt): không biết payload có dữ liệu cá nhân không, nên không xét
        // được chủ hiện tại có được nhận không. Không thì người đổi endpoint `*` về máy mình lúc module tắt (danh mục không
        // còn event đó để đòi quyền) gửi lại được lần gửi cũ.
        if self.owners.catalog.payload_readers(&row.event_name) == PayloadReaders::Nobody {
            return Ok(Some(NOT_DECLARED));
        }
        let org = row.event_org_id.map(autoxide_kernel::tenancy::OrgId::from_uuid);
        let db = tenant.db();
        let latest = db.read_latest();
        let verdict = self.owners.decide(&latest, tenant, &endpoint, &row.event_name, org).await?;
        Ok((verdict != Verdict::Deliver).then_some(NOT_WANTED))
    }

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

    /// Địa chỉ của endpoint nằm trong mạng riêng (IP hay tên miền phân giải ra đó): lần gửi `row` hỏng hẳn ngay với lý
    /// do `problem`, không thử lại, không tính vào chuỗi lỗi của bên nhận (`load`: request không rời máy). Vẫn báo
    /// `health` như mọi lần hỏng hẳn: endpoint cứ trỏ vào mạng riêng thì bị tạm dừng theo `PAUSE_AFTER`, kèm event
    /// `webhooks.endpoint_paused` — không dựng cơ chế báo riêng.
    async fn refused(
        &self,
        tenant: &TenantContext,
        row: &DeliveryRow,
        endpoint: &Endpoint,
        problem: &str,
    ) -> Result<(), Error> {
        self.finish(tenant, row, STATUS_FAILED, Answer::default(), Some(problem)).await?;
        crate::health::failed(&self.outbox, self.settings.as_ref(), tenant, endpoint).await
    }

    /// Gửi lần gửi `row` tới `target` (đã giữ chỗ) và ghi kết quả.
    async fn send(
        &self,
        job: &JobContext,
        tenant: &TenantContext,
        row: &DeliveryRow,
        target: EndpointRow,
    ) -> Result<(), Error> {
        let now = Timestamp::now();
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
        let mut request = autoxide_kernel::unstable::telemetry::propagate(request)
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
                let asked = crate::load::asked_wait(
                    status.as_u16(),
                    response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()),
                    now,
                );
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
                    asked,
                };
                if status.is_success() {
                    self.finish(tenant, row, STATUS_SUCCEEDED, answer, None).await?;
                    metrics::counter!("webhooks_delivered_total").increment(1);
                    return Ok(());
                }
                if status == reqwest::StatusCode::GONE {
                    // 410: bên nhận nói địa chỉ đã bỏ hẳn (như Svix): thử lại không giúp gì — endpoint tạm dừng
                    // (`endpoint_gone`, người quản trị bật lại khi địa chỉ dùng lại được), lần gửi hỏng hẳn ngay. Tạm
                    // dừng trước khi ghi `failed`: tạm dừng lỗi thì job thử lại khi lần gửi còn `pending`.
                    // Người vừa sửa / bật lại endpoint chen giữa (không tạm dừng được): thử lại, lần sau xét địa chỉ mới.
                    let reason = crate::health::ENDPOINT_GONE;
                    if !crate::health::pause(&self.outbox, tenant, &endpoint, reason).await? {
                        return Err(failed(
                            "the endpoint changed while it was being turned off",
                            last,
                        ));
                    }
                    self.finish(tenant, row, STATUS_FAILED, answer, Some(GONE)).await?;
                    metrics::counter!("webhooks_gone_total").increment(1);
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
            Err(error) if refused_private(&error) => {
                // Tên miền chỉ phân giải ra địa chỉ trong mạng riêng: bộ lọc chặn trước khi kết nối, request không rời
                // máy. Thử lại không giúp gì (chỉ đổi URL hay DNS mới sửa được) nên hỏng hẳn ngay, không chờ hết
                // ~50 lần thử. DNS đổi được về sau: lần gửi sau vẫn kiểm lại lúc kết nối.
                tracing::warn!(delivery_id = %row.id, "webhook host resolves only to private addresses; not retried");
                self.refused(tenant, row, &endpoint, crate::network::RESOLVES_PRIVATE).await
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
                let answer = Answer { duration_ms, sent: true, ..Answer::default() };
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
            .set(DeliveryRow::RETRY_FROM, Some(Timestamp::now()))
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
        let now = Timestamp::now();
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
            let after =
                crate::load::failed(&transaction, row.endpoint_id, now, answer.asked).await?;
            if let Some(after) = after.filter(crate::health::starts_failing) {
                crate::health::tell_failing(&self.outbox, &transaction, tenant, &after).await?;
            }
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
    /// Bên nhận xin chờ ngần này trước lần gửi kế (`Retry-After` của 429 / 503, `load::asked_wait`).
    asked: Option<autoxide_kernel::time::Duration>,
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

#[cfg(test)]
mod peer_check {
    use super::*;

    /// URL là IP viết thẳng (resolver không chạy): lớp kiểm địa chỉ thật của kết nối vẫn chặn trước khi gửi byte nào,
    /// và lỗi được nhận là "mạng riêng" (hỏng hẳn, không thử lại).
    #[tokio::test]
    async fn ip_viet_thang_trong_mang_rieng_bi_chan_luc_ket_noi() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let received = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut buffer).await.unwrap();
            buffer
        });
        let client = Sender::client(Duration::from_secs(5), false).unwrap();
        let error = client.post(format!("http://{address}/in")).body("x").send().await.unwrap_err();
        assert!(refused_private(&error), "{error:?}");
        // Kết nối mở rồi đóng ngay, không nhận byte nào của request.
        let received =
            tokio::time::timeout(Duration::from_secs(5), received).await.unwrap().unwrap();
        assert!(received.is_empty());

        // Cho phép mạng riêng thì vẫn gọi được như trước.
        let open = Sender::client(Duration::from_secs(5), true).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buffer).await;
            let _ = tokio::io::AsyncWriteExt::write_all(
                &mut stream,
                b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
            )
            .await;
        });
        let answer = open.post(format!("http://{address}/in")).body("x").send().await.unwrap();
        assert_eq!(answer.status(), reqwest::StatusCode::NO_CONTENT);
    }
}
