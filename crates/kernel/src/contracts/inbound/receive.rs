//! The route of an inbound webhook: limits, finding the tenant, checking, storing once.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Extension, Path, State};
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use utoipa::openapi::path::Paths;
use utoipa_axum::router::OpenApiRouter;

use super::{
    InboundAnswer, InboundCheck, InboundReceiver, InboundRequest, InboundWebhook, InboundWebhooks,
    not_accepted, rate_limited, refused, store,
};
use crate::error::{Error, ErrorKind};
use crate::http::CountedRequest;
use crate::http::raw_body::RawBody;
use crate::http::{ClientInfo, Headers, Routes};
use crate::response::Problem;
use crate::tenancy::{TenantContext, TenantId};
use crate::throttle::{Outcome, Throttle, address_key};

/// Outcomes of `kernel_inbound_webhooks_total`, beside `received`, `repeated` and `answered`.
const LIMITED: &str = "limited";
const REFUSED: &str = "refused";
const FAILED: &str = "failed";

/// One declared webhook with the module's receiver.
struct Hook {
    module: &'static str,
    webhook: InboundWebhook,
    receiver: Arc<dyn InboundReceiver>,
    webhooks: InboundWebhooks,
    throttle: Throttle,
}

/// The routes of `webhook` of `module`, below the module's own path.
pub(crate) fn hook_routes(
    module: &'static str,
    webhook: InboundWebhook,
    receiver: Arc<dyn InboundReceiver>,
    webhooks: InboundWebhooks,
) -> Result<Routes, Error> {
    let throttle =
        Throttle::new(crate::builtin::NAME, webhook.per_minute, Duration::from_secs(60))?;
    let own = format!("{}/{module}", crate::http::API_PREFIX);
    let tail = webhook.path.strip_prefix(&own).unwrap_or(webhook.path).to_owned();
    let hook = Arc::new(Hook { module, webhook, receiver, webhooks, throttle });
    // Khuôn tài liệu lấy từ hai handler dưới, đổi đường dẫn, mã và câu mô tả theo webhook: mỗi webhook là một thao tác riêng
    // trong OpenAPI như mọi route.
    let mut routes = documented(utoipa_axum::routes!(receive_webhook), &hook, &tail, "receive");
    if webhook.get {
        let get =
            documented(utoipa_axum::routes!(receive_webhook_get), &hook, &tail, "receive_get");
        routes = routes.merge(get);
    }
    let mut routes = Routes::from_router(routes).body_limit(webhook.max_bytes).no_store();
    if webhook.while_read_only {
        routes = routes.allowed_while_read_only();
    }
    Ok(routes)
}

fn documented(
    (schemas, mut paths, router): utoipa_axum::router::UtoipaMethodRouter<Arc<Hook>>,
    hook: &Arc<Hook>,
    tail: &str,
    verb: &str,
) -> OpenApiRouter {
    let mut own = Paths::new();
    for (_, mut item) in std::mem::take(&mut paths.paths) {
        let operations = [item.post.as_mut(), item.get.as_mut()];
        for operation in operations.into_iter().flatten() {
            // Tiền tố module được thêm khi route vào ứng dụng, như mọi thao tác.
            let name = super::addresses::operation_name(tail);
            operation.operation_id = Some(format!("{verb}_{name}"));
            operation.summary =
                Some(format!("Receive a webhook of `{}`.", hook.webhook.connection));
        }
        own.paths.insert(format!("{tail}/{{token}}"), item);
    }
    OpenApiRouter::new().routes((schemas, own, router)).with_state(hook.clone())
}

/// Receive a webhook.
///
/// Called by the tenant's provider, not by your code: the tenant copies the address from
/// `GET /api/v1/kernel/connections/webhooks` into the provider's settings. The body is the provider's own and is checked with
/// this tenant's secret before anything is stored; one sent again is received once. The success answer is the one the
/// provider expects.
#[utoipa::path(
    post,
    path = "/{token}",
    extensions(("x-public" = json!(true))),
    params(("token" = String, Path, description = "Last part of the tenant's address.")),
    responses(
        (status = "2XX", description = "Received, now or before; the body is the one the provider expects.", body = String, content_type = "*/*"),
        (status = 400, description = "The body is not what the provider documents; code `bad_request`.", body = Problem),
        (status = 401, description = "The signature or key is wrong; code `inbound.refused`.", body = Problem),
        (status = 403, description = "The tenant's plan does not include the module; code `module_not_enabled`. Or the tenant is read-only; code `tenant_read_only`.", body = Problem),
        (status = 404, description = "No tenant has this address; code `inbound.webhook_unknown`.", body = Problem),
        (status = 413, description = "The body is larger than this webhook accepts; code `payload_too_large`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `inbound.rate_limited`.", body = Problem),
        (status = 503, description = "The tenant is being moved, split or merged; code `tenant_maintenance`. Or it was split or merged and the tenant that has its data now does not accept the signature yet; code `inbound.not_accepted`. Send again.", body = Problem),
    )
)]
async fn receive_webhook(
    state: State<Arc<Hook>>,
    token: Path<String>,
    sender: Sender,
    headers: Headers,
    method: Method,
    uri: Uri,
    body: RawBody,
) -> Result<Response, Error> {
    handle(state, token, sender, headers, method, uri, body).await
}

/// Receive a webhook sent with `GET`.
///
/// Called by the tenant's provider, which sends its notification in the query string, or asks the address to echo a
/// challenge. Everything else is as for the same address with `POST`.
#[utoipa::path(
    get,
    path = "/{token}",
    extensions(("x-public" = json!(true))),
    params(("token" = String, Path, description = "Last part of the tenant's address.")),
    responses(
        (status = "2XX", description = "Received, now or before; the body is the one the provider expects.", body = String, content_type = "*/*"),
        (status = 401, description = "The signature or key is wrong; code `inbound.refused`.", body = Problem),
        (status = 403, description = "The tenant's plan does not include the module; code `module_not_enabled`. Or the tenant is read-only; code `tenant_read_only`.", body = Problem),
        (status = 404, description = "No tenant has this address; code `inbound.webhook_unknown`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `inbound.rate_limited`.", body = Problem),
        (status = 503, description = "The tenant is being moved, split or merged; code `tenant_maintenance`. Or it was split or merged and the tenant that has its data now does not accept the signature yet; code `inbound.not_accepted`. Send again.", body = Problem),
    )
)]
async fn receive_webhook_get(
    state: State<Arc<Hook>>,
    token: Path<String>,
    sender: Sender,
    headers: Headers,
    method: Method,
    uri: Uri,
    body: RawBody,
) -> Result<Response, Error> {
    // axum trả `HEAD` bằng route `GET`: một lần dò địa chỉ không phải là một thông báo.
    if method == Method::HEAD {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    handle(state, token, sender, headers, method, uri, body).await
}

/// Who sent the request: its address, and its place in the server's limit per address.
type Sender = (ClientInfo, Option<Extension<CountedRequest>>);

async fn handle(
    State(hook): State<Arc<Hook>>,
    Path(token): Path<String>,
    sender: Sender,
    headers: Headers,
    method: Method,
    uri: Uri,
    body: RawBody,
) -> Result<Response, Error> {
    let request = InboundRequest {
        method: method.as_str().to_owned(),
        query: uri.query().unwrap_or_default().to_owned(),
        headers,
        body: body.into_bytes(),
    };
    let result = hook.take(&token, &sender, &request).await;
    // Địa chỉ thật được miễn trần chung theo địa chỉ gọi, trừ request không trần nào của webhook giữ lại: vượt trần của nó, hay
    // khách đang bảo trì. Không thì ai có một địa chỉ thật gửi được không giới hạn.
    if let (Err(error), Some(Extension(counted))) = (&result, &sender.1)
        && (error.kind() == ErrorKind::TooManyRequests || error.code() == "tenant_maintenance")
    {
        counted.count_again();
    }
    // Chỉ tên webhook và kết cục: không địa chỉ, thân, header hay ID của nhà cung cấp.
    let outcome = match &result {
        Ok((outcome, _)) => outcome,
        Err(error) if error.kind() == ErrorKind::TooManyRequests => LIMITED,
        Err(error) if error.kind().status() < 500 => REFUSED,
        Err(_) => FAILED,
    };
    metrics::counter!("kernel_inbound_webhooks_total", "module" => hook.module, "outcome" => outcome)
        .increment(1);
    if let Err(error) = &result {
        tracing::warn!(
            connection = hook.webhook.connection,
            code = error.code(),
            "inbound webhook not received"
        );
    }
    result.and_then(|(_, answer)| respond(answer))
}

impl Hook {
    async fn take(
        &self,
        token: &str,
        (client, counted): &Sender,
        request: &InboundRequest,
    ) -> Result<(&'static str, InboundAnswer), Error> {
        let mut link = self.webhooks.tenants_of(self.webhook.path, token).await?;
        let issuer = link.issued_by();
        // Token thật: từ đây trần của chính webhook áp dụng, không phải trần chung theo địa chỉ gọi. Một nhà cung cấp gửi cho
        // mọi khách từ vài địa chỉ: tính chung thì khách này làm nghẽn thông báo của khách kia.
        if let Some(Extension(counted)) = counted {
            counted.uncount();
        }
        let entitlements = self.webhooks.directory().entitlements().clone();
        let mut counted = false;
        // Không bao giờ hỏi khách sau khi chưa biết câu trả lời của khách trước: hai khách sau một lượt tách có thể giữ cùng
        // secret, nên khách sau sẽ nhận nhầm thông báo của khách trước.
        while let Some((tenant, state)) = link.next_in_order().await? {
            // Khách không được nhận lúc này vẫn được hỏi `check` (không ghi gì): thông báo của nó thì trả đúng lý do, không
            // phải của nó thì mới tới khách sau. Riêng khách đang tách, gộp, dời thì dữ liệu đang đi, không hỏi được: gửi lại.
            let mut blocked = match state {
                Err(error) if error.kind().status() >= 500 => return Err(error),
                state => state.err(),
            };
            // Đếm một lần mỗi request, ở khách đầu tiên.
            if !std::mem::replace(&mut counted, true) {
                self.count(&tenant, client).await?;
            }
            // Lớp chặn theo gói của route không biết khách (request không nêu): hỏi ở đây.
            match entitlements.require_module(tenant.id(), self.module).await {
                Err(error) if error.kind() == ErrorKind::Forbidden => blocked = Some(error),
                other => other?,
            }
            let checked = match self.receiver.check(&tenant, request).await {
                // Khách này chưa đặt tài khoản ở nhà cung cấp (khách nhận sau một lượt gộp): request không phải của nó.
                Err(error) if error.code() == "provider.not_configured" => InboundCheck::Refused,
                checked => checked?,
            };
            if checked != InboundCheck::Refused
                && let Some(error) = blocked
            {
                return Err(error);
            }
            match checked {
                InboundCheck::Refused => {}
                InboundCheck::Answer(answer) => return Ok(("answered", acceptable(answer)?)),
                InboundCheck::Delivery(id) => {
                    if !self.webhook.while_read_only {
                        self.webhooks.directory().ensure_writable(&tenant).await?;
                    }
                    return self.store(&tenant, issuer, &id, request).await;
                }
            }
        }
        // Theo sổ tách / gộp, không theo khách vừa hỏi được: khách giữ dữ liệu có thể đang được gộp tiếp nên không mở được.
        // Dữ liệu của khách cấp địa chỉ đã sang khách khác, mà secret không đi theo: một thông báo thật bị từ chối cho tới khi
        // khách nhận đặt secret. Để nhà cung cấp gửi lại; `refusal` của module (có khi là một câu 2xx) sẽ làm mất nó.
        if link.has_moved() {
            return Err(not_accepted());
        }
        match self.receiver.refusal() {
            Some(answer) => Ok((REFUSED, acceptable(answer)?)),
            None => Err(refused()),
        }
    }

    async fn count(&self, tenant: &TenantContext, client: &ClientInfo) -> Result<(), Error> {
        let kind = format!("inbound:{}", self.webhook.path);
        let key = client.ip.map_or(kind.clone(), |ip| address_key(&kind, ip));
        match self.throttle.hit(tenant, &key).await? {
            Outcome::Allowed => Ok(()),
            Outcome::Limited { retry_after } => Err(rate_limited(retry_after)),
        }
    }

    /// Receives notification `id` of `tenant` unless it was received before; the answer to give.
    async fn store(
        &self,
        tenant: &TenantContext,
        issuer: TenantId,
        id: &str,
        request: &InboundRequest,
    ) -> Result<(&'static str, InboundAnswer), Error> {
        if id.trim().is_empty() {
            // Mã rỗng thì mọi thông báo trùng nhau: chỉ thông báo đầu được nhận.
            return Err(Error::internal(format!(
                "the receiver of `{}` gave an empty id for a notification",
                self.webhook.connection
            )));
        }
        let key = store::delivery_key(issuer, self.webhook.path, id);
        let transaction = tenant.db().begin_write().await?;
        if !store::claim(&transaction, tenant, key).await? {
            transaction.rollback().await?;
            // Không còn dòng: vừa bị dọn vì quá hạn nhớ, thông báo đã nhận từ lâu.
            let given = store::answer_given(tenant, key).await?;
            return Ok(("repeated", given.unwrap_or_else(InboundAnswer::no_content)));
        }
        let received = async {
            let answer = self.receiver.receive(tenant, &transaction, request).await?;
            let answer = acceptable(answer)?;
            store::keep_answer(&transaction, key, &answer).await?;
            Ok::<_, Error>(answer)
        };
        match received.await {
            Ok(answer) => {
                transaction.commit().await?;
                tracing::info!(tenant_id = %tenant.id(), connection = self.webhook.connection, "inbound webhook received");
                Ok(("received", answer))
            }
            Err(error) => {
                transaction.rollback().await?;
                Err(error)
            }
        }
    }
}

/// `answer`, when it can be sent: a success, with a content type HTTP accepts. Checked before anything is committed.
fn acceptable(answer: InboundAnswer) -> Result<InboundAnswer, Error> {
    let status = StatusCode::from_u16(answer.status).ok();
    if answer.body.contains('\0') {
        // PostgreSQL không lưu được: từ chối trên cả hai database, như nhau.
        return Err(Error::internal("an inbound webhook was answered with a NUL character"));
    }
    if !status.is_some_and(|status| status.is_success()) {
        return Err(Error::internal(format!(
            "an inbound webhook was answered with status {}: an `InboundAnswer` is a success (2xx); return an error to \
             make the provider send again",
            answer.status
        )));
    }
    axum::http::HeaderValue::from_str(&answer.content_type).map_err(Error::internal)?;
    Ok(answer)
}

fn respond(answer: InboundAnswer) -> Result<Response, Error> {
    let status = StatusCode::from_u16(answer.status).map_err(Error::internal)?;
    if status == StatusCode::NO_CONTENT {
        return Ok(status.into_response());
    }
    Ok((status, [(header::CONTENT_TYPE, answer.content_type)], answer.body).into_response())
}
