//! Endpoint REST về lần gửi: xem (danh sách, chi tiết), gửi lại, gửi lại hàng loạt, gửi thử.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Accepted, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::permissions::WEBHOOKS_MANAGE;
use crate::service::{
    Attempt, Delivery, DeliveryFilter, Recovered, ShownDelivery, WebhookService, Withheld,
};

pub(super) fn routes(service: Arc<WebhookService>) -> Routes {
    routes![
        list_deliveries,
        list_all_deliveries,
        get_delivery,
        list_attempts,
        redeliver,
        recover_deliveries,
        replay_skipped_deliveries,
        send_test_event
    ]
    .with_state(service)
}

/// One attempt to deliver one event to one endpoint, with its retries.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryResponse {
    /// Also the `webhook-id` header: the same on every retry, to drop duplicates.
    id: Uuid,
    /// Id of the event (`data.id` in the body).
    event_id: Uuid,
    #[schema(example = "auth.user_created")]
    event_name: String,
    /// `pending` (sending or waiting for a retry), `succeeded`, `failed` (gave up), `sandboxed`
    /// (in a sandbox, to a URL not listed in `kernel.sandbox.webhook_urls`: kept in the sandbox
    /// message box, not sent) or `skipped` (the endpoint was turned off when the event happened: not sent; see
    /// `POST /api/v1/webhooks/{id}/replay-skipped`).
    #[schema(example = "succeeded")]
    status: String,
    attempts: i32,
    /// HTTP status of the last answer; `null` when there was none.
    #[schema(example = 200)]
    response_status: Option<i32>,
    /// Why the last attempt failed, in English. A reason the server decided without sending starts with a stable
    /// code and `: ` — `insecure_url:` (the address is `http://` and `AUTOXIDE_WEBHOOKS_ALLOW_HTTP` is off) or
    /// `endpoint_gone:` (the receiver answered 410 Gone; the endpoint was turned off).
    last_error: Option<String>,
    created_at: Timestamp,
    last_attempt_at: Option<Timestamp>,
    delivered_at: Option<Timestamp>,
}

impl From<Delivery> for DeliveryResponse {
    fn from(row: Delivery) -> Self {
        DeliveryResponse {
            id: row.id,
            event_id: row.event_id,
            event_name: row.event_name,
            status: row.status,
            attempts: row.attempts,
            response_status: row.response_status,
            last_error: row.last_error,
            created_at: row.created_at,
            last_attempt_at: row.last_attempt_at,
            delivered_at: row.delivered_at,
        }
    }
}

/// One delivery with what was sent and the start of the last answer.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryDetailResponse {
    #[serde(flatten)]
    delivery: DeliveryResponse,
    /// The exact JSON body sent (the signed event: `type`, `timestamp`, `sandbox`, `data`); `null` when `withheld`, and
    /// once removed, `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days (7 by default) after the delivery succeeded, failed for
    /// good or was skipped.
    #[schema(value_type = Option<Object>)]
    payload: serde_json::Value,
    /// The first 2048 bytes of the body the endpoint answered with on the last attempt (as text); `null` when it
    /// answered nothing, could not be reached, when `withheld` (it may repeat the payload), or once removed with
    /// `payload`.
    #[schema(example = "{\"error\":\"unknown customer\"}")]
    response_body: Option<String>,
    /// Why you do not see `payload` and `response_body`; `null` when nothing is kept from you. The delivery itself was
    /// sent whole.
    withheld: Option<WithheldResponse>,
}

/// Why the payload of a delivery is kept from the caller.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct WithheldResponse {
    /// `personal_data`: the payload carries personal data and you lack `permission`; `event_not_declared`: no running
    /// module declares the event (its module is turned off), so nobody sees the payload.
    #[schema(example = "personal_data")]
    reason: String,
    /// The permission that shows it, held at the event's unit (`personal_permission` in
    /// `GET /api/v1/kernel/modules`); `null` for `event_not_declared`.
    #[schema(example = "auth.read_personal")]
    permission: Option<String>,
}

impl From<Withheld> for WithheldResponse {
    fn from(withheld: Withheld) -> Self {
        let (reason, permission) = match withheld {
            Withheld::PersonalData(permission) => {
                ("personal_data", Some(permission.name().to_owned()))
            }
            Withheld::EventNotDeclared => ("event_not_declared", None),
        };
        WithheldResponse { reason: reason.to_owned(), permission }
    }
}

impl From<ShownDelivery> for DeliveryDetailResponse {
    fn from(shown: ShownDelivery) -> Self {
        let ShownDelivery { row, withheld } = shown;
        // Thân đã lưu luôn là JSON do máy chủ dựng; dòng hỏng (không xảy ra) thì trả chuỗi thô để vẫn xem được.
        // Thân rỗng: đã bị xoá theo hạn giữ, hay bị che với người đọc (`withheld`).
        let payload = if row.body.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&row.body).unwrap_or(serde_json::Value::String(row.body.clone()))
        };
        let response_body = row.response_body.clone();
        let withheld = withheld.map(WithheldResponse::from);
        DeliveryDetailResponse { delivery: row.into(), payload, response_body, withheld }
    }
}

/// One attempt to send a delivery.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AttemptResponse {
    id: Uuid,
    /// Its number within the delivery: 1 for the first try, then 2, 3… (the delivery's `attempts` after it).
    #[schema(example = 1)]
    attempt: i32,
    attempted_at: Timestamp,
    /// HTTP status the endpoint answered with; `null` when it did not answer (or nothing was sent).
    #[schema(example = 503)]
    response_status: Option<i32>,
    /// Milliseconds from sending the request to reading the answer (or the failure); `null` when nothing was sent
    /// (the endpoint was off, the address not allowed, a sandbox).
    #[schema(example = 182)]
    duration_ms: Option<i32>,
    /// Why it failed, in a few words; `null` when it succeeded.
    #[schema(example = "the endpoint answered 503 Service Unavailable")]
    error: Option<String>,
}

impl From<Attempt> for AttemptResponse {
    fn from(row: Attempt) -> Self {
        AttemptResponse {
            id: row.id,
            attempt: row.attempt,
            attempted_at: row.attempted_at,
            response_status: row.response_status,
            duration_ms: row.duration_ms,
            error: row.error,
        }
    }
}

/// Failed deliveries to send again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecoverRequest {
    /// Send again the failed deliveries created from this moment on (UTC, RFC 3339); deliveries are kept 30 days.
    #[schema(example = "2026-12-01T00:00:00Z")]
    since: Timestamp,
}

/// What `recover` or `replay-skipped` queued.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RecoverResponse {
    /// How many deliveries are `pending` again.
    queued: u32,
    /// `true` when more deliveries are left (at most 100 are queued per call): call again (with the same `since` for
    /// `recover`).
    more: bool,
}

impl From<Recovered> for RecoverResponse {
    fn from(recovered: Recovered) -> Self {
        RecoverResponse { queued: recovered.queued, more: recovered.more }
    }
}

/// List the deliveries of an endpoint, to see what was sent and what failed.
///
/// Requires `webhooks.manage`. Newest first unless `order=asc`. Kept for 30 days.
#[endpoint(
    get,
    path = "/{id}/deliveries",
    permission = "webhooks.manage",
    operation_id = "list_webhook_deliveries",
    params(("id" = Uuid, Path, description = "Id of the endpoint."), PageQuery),
    responses(
        (status = 200, description = "One page of deliveries.", body = Page<DeliveryResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_deliveries(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<DeliveryResponse>, Error> {
    principal.may_attempt(&WEBHOOKS_MANAGE)?;
    let page = service.deliveries(&tenant, &principal, id, &PageRequest::try_from(query)?).await?;
    Ok(page.map(DeliveryResponse::from))
}

/// Which deliveries to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeliveriesFilter {
    /// `pending`, `succeeded`, `failed`, `sandboxed` or `skipped`.
    #[param(example = "failed")]
    status: Option<String>,
    /// Only deliveries to this endpoint.
    endpoint_id: Option<Uuid>,
    /// Only deliveries of this event kind, e.g. `auth.user_created` (exact name, up to 200 characters).
    #[param(example = "auth.user_created")]
    event_name: Option<String>,
    /// Only deliveries created at or after this moment (UTC, RFC 3339).
    from: Option<Timestamp>,
    /// Only deliveries created before this moment (UTC, RFC 3339); must be after `from`.
    to: Option<Timestamp>,
}

impl From<DeliveriesFilter> for DeliveryFilter {
    fn from(filter: DeliveriesFilter) -> Self {
        DeliveryFilter {
            status: filter.status,
            endpoint_id: filter.endpoint_id,
            event_name: filter.event_name,
            from: filter.from,
            to: filter.to,
        }
    }
}

/// List the deliveries of every endpoint, e.g. the failed ones.
///
/// Requires `webhooks.manage`; only deliveries to endpoints you manage. Newest first unless `order=asc`. Filter by
/// `status`, `endpoint_id`, `event_name` and the creation time (`from` inclusive, `to` exclusive). Kept for 30 days.
#[endpoint(
    get,
    path = "/deliveries",
    permission = "webhooks.manage",
    operation_id = "list_all_webhook_deliveries",
    params(PageQuery, DeliveriesFilter),
    responses(
        (status = 200, description = "One page of deliveries.", body = Page<DeliveryResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A filter (`status`, `event_name`, `from` / `to`) or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_all_deliveries(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
    Query(filter): Query<DeliveriesFilter>,
) -> Result<Page<DeliveryResponse>, Error> {
    principal.may_attempt(&WEBHOOKS_MANAGE)?;
    let page = service
        .all_deliveries(&tenant, &principal, &filter.into(), &PageRequest::try_from(query)?)
        .await?;
    Ok(page.map(DeliveryResponse::from))
}

/// Send a delivery again.
///
/// Requires `webhooks.manage`. Reopens a delivery that succeeded or failed for good and sends it
/// again with the same body and `webhook-id` (receivers can drop it if they already handled it),
/// retrying as usual. Not for a `skipped` delivery (use `POST /api/v1/webhooks/{id}/replay-skipped`), nor once its body
/// was removed (`AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`). Recorded in the audit log. At most 60 calls per minute for the
/// endpoints sending to one address (`scheme://host:port`).
#[endpoint(
    post,
    path = "/deliveries/{id}/redeliver",
    permission = "webhooks.manage",
    operation_id = "redeliver_webhook",
    params(("id" = Uuid, Path, description = "Id of the delivery.")),
    responses(
        (status = 202, description = "Queued; the delivery is `pending` again.", body = Data<DeliveryResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage` at the endpoint's unit, code `permission_denied`; or the unit is not active, code `org_frozen`.", body = Problem),
        (status = 404, description = "No delivery to an endpoint you manage has this id; code `webhooks.delivery_not_found`.", body = Problem),
        (status = 409, description = "The delivery is still being sent or retried, code `webhooks.delivery_in_progress`; or it was skipped, code `webhooks.delivery_skipped`; or its body was removed, code `webhooks.delivery_body_removed`.", body = Problem),
        (status = 429, description = "More than 60 calls in a minute for endpoints sending to this address; code `webhooks.rate_limited`, wait `Retry-After` seconds.", body = Problem),
    )
)]
async fn redeliver(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Accepted<DeliveryResponse>, Error> {
    let delivery = service.redeliver(&tenant, &principal, id).await?;
    Ok(Accepted(DeliveryResponse::from(delivery)))
}

/// Get one delivery, with the body sent and the start of the endpoint's answer.
///
/// Requires `webhooks.manage`; only deliveries to endpoints you manage. Kept for 30 days. When the event carries
/// personal data, `payload` and `response_body` also need its `personal_permission` (`GET /api/v1/kernel/modules`) at
/// the event's unit: without it both are `null` and `withheld` says why; the rest stays.
#[endpoint(
    get,
    path = "/deliveries/{id}",
    permission = "webhooks.manage",
    operation_id = "get_webhook_delivery",
    params(("id" = Uuid, Path, description = "Id of the delivery.")),
    responses(
        (status = 200, description = "The delivery.", body = Data<DeliveryDetailResponse>),
        (status = 401, description = "Not signed in; or the payload carries personal data you may see only after a recent sign-in: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No delivery to an endpoint you manage has this id; code `webhooks.delivery_not_found`.", body = Problem),
    )
)]
async fn get_delivery(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<DeliveryDetailResponse>, Error> {
    let delivery = service.delivery(&tenant, &principal, id).await?;
    Ok(Data { data: delivery.into() })
}

/// List every attempt to send one delivery: when, the HTTP status, how long it took and why it failed.
///
/// Requires `webhooks.manage`; only deliveries to endpoints you manage. Newest first unless `order=asc`. Kept for
/// `AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS` days (30 by default), and never longer than the delivery.
#[endpoint(
    get,
    path = "/deliveries/{id}/attempts",
    permission = "webhooks.manage",
    operation_id = "list_webhook_delivery_attempts",
    params(("id" = Uuid, Path, description = "Id of the delivery."), PageQuery),
    responses(
        (status = 200, description = "One page of attempts.", body = Page<AttemptResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No delivery to an endpoint you manage has this id; code `webhooks.delivery_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_attempts(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<AttemptResponse>, Error> {
    principal.may_attempt(&WEBHOOKS_MANAGE)?;
    let page = service.attempts(&tenant, &principal, id, &PageRequest::try_from(query)?).await?;
    Ok(page.map(AttemptResponse::from))
}

/// Send the failed deliveries of an endpoint again, e.g. after it was down.
///
/// Requires `webhooks.manage` at the endpoint's unit. Queues again the deliveries that failed for good since
/// `since`, oldest first, at most 100 per call (`more`: call again), with their original body and `webhook-id`;
/// deliveries whose body was removed (`AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`) stay as they are. Turn the endpoint on
/// first. Recorded in the audit log (`webhooks.deliveries_recovered`). At most 60 calls per hour
/// for the endpoints sending to one address (`scheme://host:port`).
#[endpoint(
    post,
    path = "/{id}/recover",
    permission = "webhooks.manage",
    operation_id = "recover_webhook_deliveries",
    params(("id" = Uuid, Path, description = "Id of the endpoint.")),
    request_body = RecoverRequest,
    responses(
        (status = 202, description = "Queued.", body = Data<RecoverResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage` at the endpoint's unit, code `permission_denied`; or the unit is not active, code `org_frozen`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
        (status = 409, description = "The endpoint is turned off; code `webhooks.endpoint_disabled`.", body = Problem),
        (status = 422, description = "`since` is missing, invalid or in the future; see `errors`.", body = Problem),
        (status = 429, description = "More than 60 calls in an hour for endpoints sending to this address; code `webhooks.rate_limited`, wait `Retry-After` seconds.", body = Problem),
    )
)]
async fn recover_deliveries(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RecoverRequest>,
) -> Result<Accepted<RecoverResponse>, Error> {
    let recovered = service.recover(&tenant, &principal, id, input.since).await?;
    Ok(Accepted(recovered.into()))
}

/// Send again the deliveries an endpoint skipped while it was turned off.
///
/// Requires `webhooks.manage` at the endpoint's unit and a recent sign-in (step-up); when an AI agent calls it, a
/// person must approve first. Events that happened while the endpoint was turned off (by a person or by the server)
/// are kept as `skipped` deliveries, not sent. Turn the endpoint on, then call this: it queues the skipped deliveries
/// whose body is still kept (`AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days, 7 by default), oldest first, at most 100 per
/// call (`more`: call again), with their original body and `webhook-id`. Each delivery is queued once: calling again,
/// even at the same time, never sends one twice. Recorded in the audit log (`webhooks.deliveries_recovered`,
/// `status: skipped`). Shares the limit of `recover`: at most 60 calls per hour for the endpoints sending to one address
/// (`scheme://host:port`).
#[endpoint(
    post,
    path = "/{id}/replay-skipped",
    permission = "webhooks.manage",
    operation_id = "replay_skipped_webhook_deliveries",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the endpoint.")),
    responses(
        (status = 202, description = "Queued.", body = Data<RecoverResponse>),
        (status = 401, description = "Not signed in, or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage` at the endpoint's unit, code `permission_denied`; or the unit is not active, code `org_frozen`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
        (status = 409, description = "The endpoint is turned off; code `webhooks.endpoint_disabled`.", body = Problem),
        (status = 429, description = "More than 60 calls (`recover` and `replay-skipped` together) in an hour for endpoints sending to this address; code `webhooks.rate_limited`, wait `Retry-After` seconds.", body = Problem),
    )
)]
async fn replay_skipped_deliveries(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Accepted<RecoverResponse>, Error> {
    let replayed = service.replay_skipped(&tenant, &principal, id).await?;
    Ok(Accepted(replayed.into()))
}

/// Send a test event to an endpoint.
///
/// Requires `webhooks.manage` at the endpoint's unit. Sends an event of type `webhooks.test` to this endpoint only,
/// signed and retried like any other, whatever events it subscribes to; its payload carries no data
/// (`endpoint_id`, `message`). Follow it with `GET /api/v1/webhooks/deliveries/{id}`. Recorded in the audit log
/// (`webhooks.test_sent`). At most 10 tests per minute for the endpoints sending to one address
/// (`scheme://host:port`).
#[endpoint(
    post,
    path = "/{id}/test",
    permission = "webhooks.manage",
    operation_id = "send_webhook_test",
    params(("id" = Uuid, Path, description = "Id of the endpoint.")),
    responses(
        (status = 202, description = "Queued; the new delivery.", body = Data<DeliveryResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage` at the endpoint's unit, code `permission_denied`; or the unit is not active, code `org_frozen`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
        (status = 409, description = "The endpoint is turned off; code `webhooks.endpoint_disabled`.", body = Problem),
        (status = 429, description = "More than 10 tests in a minute for endpoints sending to this address; code `webhooks.rate_limited`, wait `Retry-After` seconds.", body = Problem),
    )
)]
async fn send_test_event(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Accepted<DeliveryResponse>, Error> {
    let delivery = service.send_test(&tenant, &principal, id).await?;
    Ok(Accepted(delivery.into()))
}
