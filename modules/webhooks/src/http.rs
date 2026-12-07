//! Endpoint REST của module `webhooks`, dưới `/api/v1/webhooks`. Mọi endpoint cần
//! permission `webhooks.manage`; service kiểm phạm vi nhánh (xem `scope`).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use autoxide_kernel::response::{Accepted, Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::http::NoStore;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::permissions::WEBHOOKS_MANAGE;
use crate::service::{Delivery, Endpoint, EndpointChanges, NewEndpoint, WebhookService};

pub(crate) fn routes(service: Arc<WebhookService>) -> Routes {
    routes![
        list_event_types,
        list_endpoints,
        create_endpoint,
        get_endpoint,
        update_endpoint,
        delete_endpoint,
        rotate_secret,
        list_deliveries,
        list_all_deliveries,
        redeliver
    ]
    .with_state(service)
    // Thân gửi tới endpoint của khách: phần `webhooks` của OpenAPI.
    .webhook::<crate::payload::WebhookEvent>(crate::payload::webhook())
}

/// A kind of event that endpoints can subscribe to.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EventTypeResponse {
    #[schema(example = "auth.user_created")]
    name: String,
    description: String,
    /// Set when the event is deprecated: it is still sent, but subscribe to `successor` instead.
    deprecated: Option<EventDeprecation>,
    /// The JSON Schema (2020-12) of `data.payload` for this event, child types under `$defs`; `null` for an event of
    /// an experimental module whose payload has no contract yet.
    payload_schema: Option<serde_json::Value>,
}

/// The deprecation of an event kind.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EventDeprecation {
    /// The day it was deprecated (`YYYY-MM-DD`, UTC).
    #[schema(example = "2027-01-15")]
    since: String,
    /// The event that replaces it.
    #[schema(example = "orders.order_placed_v2")]
    successor: String,
}

/// A webhook endpoint: an address that receives events. Its secret is never listed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EndpointResponse {
    id: Uuid,
    #[schema(example = "https://example.com/hooks/autoxide")]
    url: String,
    #[schema(example = "Sync users to the CRM")]
    description: String,
    /// Event names it receives; `*` means every event.
    #[schema(example = json!(["auth.user_created", "auth.user_deleted"]))]
    events: Vec<String>,
    /// When it was turned off; `null` while it receives events.
    disabled_at: Option<Timestamp>,
    /// Why the server turned it off: `owner_unavailable` (the person who answers for this unit's endpoint no
    /// longer has an account), `permission_lost` (they can no longer receive its events) or `credential_revoked`
    /// (the API key or app approval used to create, point or turn it on last was revoked — also for an endpoint of
    /// the whole tenant), or `review_after_upgrade` (it existed before endpoints had a unit; check it is meant to
    /// receive every unit's events, then turn it on). `null` when a person turned it off, or
    /// while it is on. Turning it on again makes you the person who answers for it.
    paused_reason: Option<String>,
    /// The unit whose events it receives (its own and those of the units below it); `null`: an endpoint of the
    /// whole tenant, receiving every unit's events.
    org_id: Option<Uuid>,
    /// The newest delivery to this endpoint; `null` when nothing was sent yet. Only in the list
    /// and when reading one endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_delivery: Option<Option<LastDelivery>>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

/// The newest delivery to an endpoint.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LastDelivery {
    id: Uuid,
    #[schema(example = "auth.user_created")]
    event_name: String,
    /// `pending` (sending or waiting for a retry), `succeeded`, `failed` (gave up) or `sandboxed`
    /// (kept in the sandbox message box) — the same values as a delivery's `status`.
    #[schema(example = "succeeded")]
    status: String,
    /// HTTP status the endpoint answered with, on the last attempt; `null` when it did not answer.
    response_status: Option<i32>,
    /// When it was last tried; `null` while it waits for its first attempt.
    last_attempt_at: Option<Timestamp>,
    created_at: Timestamp,
}

impl From<crate::entity::DeliveryRow> for LastDelivery {
    fn from(row: crate::entity::DeliveryRow) -> Self {
        LastDelivery {
            id: row.id,
            event_name: row.event_name,
            status: row.status,
            response_status: row.response_status,
            last_attempt_at: row.last_attempt_at,
            created_at: row.created_at,
        }
    }
}

/// Which endpoints to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct EndpointFilter {
    /// `active`: only endpoints that receive events; `disabled`: only turned-off ones.
    #[param(inline)]
    status: Option<EndpointStatus>,
}

/// Whether an endpoint receives events.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EndpointStatus {
    Active,
    Disabled,
}

impl From<Endpoint> for EndpointResponse {
    fn from(endpoint: Endpoint) -> Self {
        EndpointResponse {
            id: endpoint.id,
            url: endpoint.url,
            description: endpoint.description,
            events: endpoint.events,
            disabled_at: endpoint.disabled_at,
            paused_reason: endpoint.paused_reason,
            org_id: endpoint.org_id,
            last_delivery: None,
            created_at: endpoint.created_at,
            updated_at: endpoint.updated_at,
        }
    }
}

/// A new endpoint and its signing secret, shown only once.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CreatedEndpointResponse {
    /// Verify the `webhook-signature` header of each request with this secret (Standard
    /// Webhooks). Store it now: it cannot be shown again, only replaced.
    #[schema(example = "whsec_EXAMPLE-not-a-real-secret")]
    secret: String,
    #[serde(flatten)]
    endpoint: EndpointResponse,
}

/// A new signing secret, shown only once.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SecretResponse {
    #[schema(example = "whsec_EXAMPLE-not-a-real-secret")]
    secret: String,
}

/// A new endpoint.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateEndpointRequest {
    /// Where to send events: an `https://` address, up to 2048 characters.
    #[schema(example = "https://example.com/hooks/autoxide")]
    url: String,
    /// What the endpoint is for, up to 200 characters.
    #[serde(default)]
    description: String,
    /// Event names to receive (see `GET /api/v1/webhooks/events`), or `["*"]` for every
    /// event.
    #[schema(example = json!(["auth.user_created"]))]
    events: Vec<String>,
    /// The unit whose events it receives (that unit and the units below it), where you hold `webhooks.manage`
    /// and the events' `stream_permission`. Omitted: the whole tenant when you manage webhooks for the whole
    /// tenant, otherwise the only unit where you do (required when there are several). Events that name no unit
    /// reach only endpoints of the whole tenant.
    org_id: Option<Uuid>,
}

/// Changes to an endpoint. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateEndpointRequest {
    url: Option<String>,
    description: Option<String>,
    events: Option<Vec<String>>,
    /// `true` stops sending to it (pending retries are dropped); `false` starts again.
    disabled: Option<bool>,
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
    /// `pending` (sending or waiting for a retry), `succeeded`, `failed` (gave up) or `sandboxed`
    /// (in a sandbox, to a URL not listed in `kernel.sandbox.webhook_urls`: kept in the sandbox
    /// message box, not sent).
    #[schema(example = "succeeded")]
    status: String,
    attempts: i32,
    /// HTTP status of the last answer; `null` when there was none.
    #[schema(example = 200)]
    response_status: Option<i32>,
    /// Why the last attempt failed.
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

/// List the kinds of events endpoints can receive.
///
/// Requires `webhooks.manage`. By name unless `order=desc`; paged with `limit` / `cursor`;
/// descriptions follow `Accept-Language`.
#[endpoint(
    get,
    path = "/events",
    permission = "webhooks.manage",
    operation_id = "list_webhook_event_types",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the event kinds, by name.", body = Page<EventTypeResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_event_types(
    State(service): State<Arc<WebhookService>>,
    principal: Principal,
    language: autoxide_kernel::i18n::Language,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<EventTypeResponse>, Error> {
    principal.require(&WEBHOOKS_MANAGE)?;
    let page = PageRequest::try_from(page)?;
    // Sổ event do các module khai trong code, không nằm trong database: `page_of` theo tên (duy nhất).
    let events = service
        .event_catalog()
        .iter()
        .map(|event| EventTypeResponse {
            name: event.name().to_owned(),
            description: service.describe(event.description(), language),
            deprecated: event.deprecation().map(|(since, successor)| EventDeprecation {
                since: since.to_owned(),
                successor: successor.to_owned(),
            }),
            payload_schema: event.payload_schema(),
        })
        .collect();
    page_of(events, |event: &EventTypeResponse| event.name.clone(), &page)
}

/// List webhook endpoints.
///
/// Requires `webhooks.manage`. Newest first unless `order=asc`. Each endpoint carries its
/// newest delivery (`last_delivery`); `status` keeps only active or disabled endpoints.
#[endpoint(
    get,
    path = "/",
    permission = "webhooks.manage",
    operation_id = "list_webhook_endpoints",
    params(EndpointFilter, PageQuery),
    responses(
        (status = 200, description = "One page of endpoints.", body = Page<EndpointResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_endpoints(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<EndpointFilter>,
    Query(query): Query<PageQuery>,
) -> Result<Page<EndpointResponse>, Error> {
    principal.require(&WEBHOOKS_MANAGE)?;
    let active = filter.status.map(|status| matches!(status, EndpointStatus::Active));
    let page = service.list(&tenant, &principal, active, &PageRequest::try_from(query)?).await?;
    let ids: Vec<Uuid> = page.data.iter().map(|endpoint| endpoint.id).collect();
    let mut last = service.last_deliveries(&tenant, &ids).await?;
    Ok(page.map(|endpoint| {
        let delivery = last.remove(&endpoint.id).map(LastDelivery::from);
        EndpointResponse { last_delivery: Some(delivery), ..EndpointResponse::from(endpoint) }
    }))
}

/// Create a webhook endpoint.
///
/// Requires `webhooks.manage` with a recent sign-in (step-up), and for each subscribed event its `stream_permission`
/// and, when its payload carries personal data, its `personal_permission` (`*`: all of them) — all at the endpoint's unit (`org_id`; the whole tenant for an
/// endpoint of the whole tenant). An endpoint of one unit receives only events of that unit and the units below it,
/// and only while you can still see them: if you lose the permissions, your account or the credential you used, the
/// server turns it off (`paused_reason`, event `webhooks.endpoint_paused`). From now on, every event it subscribes to is sent to
/// `url` as a signed `POST` (Standard Webhooks headers `webhook-id`,
/// `webhook-timestamp`, `webhook-signature`); answer with any 2xx within 10 seconds
/// (`AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS`).
/// Other answers are retried with growing delays for about two hours. The response
/// carries the signing secret, shown only once.
#[endpoint(
    post,
    path = "/",
    permission = "webhooks.manage",
    operation_id = "create_webhook_endpoint",
    request_body = CreateEndpointRequest,
    responses(
        (status = 201, description = "Created; store `secret` now.", body = Data<CreatedEndpointResponse>),
        (status = 401, description = "Not signed in, or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`, or the `stream_permission` or `personal_permission` of a subscribed event (see `GET /api/v1/kernel/modules`), code `permission_denied`; or held only at other units than `org_id`, code `org_out_of_scope`; or a unit's endpoint asked by someone who entered from another tenant, code `webhooks.owner_outside_tenant`.", body = Problem),
        (status = 422, description = "A value is invalid — e.g. the address is not `https://`, an event name is unknown, or `org_id` is missing while you manage webhooks in several units; `errors` lists every problem.", body = Problem),
    )
)]
async fn create_endpoint(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateEndpointRequest>,
) -> Result<NoStore<Created<CreatedEndpointResponse>>, Error> {
    // Điểm nhận mới là một chương trình nhận dữ liệu cá nhân: phiên vừa xác nhận lại (step-up).
    principal.require_fresh(&WEBHOOKS_MANAGE)?;
    let input = NewEndpoint {
        url: input.url,
        description: input.description,
        events: input.events,
        org_id: input.org_id,
    };
    let created = service.create(&tenant, &principal, input).await?;
    let path = format!("/webhooks/{}", created.endpoint.id);
    let data =
        CreatedEndpointResponse { secret: created.secret, endpoint: created.endpoint.into() };
    // Secret chỉ trả một lần: `Cache-Control: no-store` — proxy không giữ, lớp idempotency không lưu.
    Ok(NoStore(Created::new(path, data)))
}

/// Get a webhook endpoint.
///
/// Requires `webhooks.manage`.
#[endpoint(
    get,
    path = "/{id}",
    permission = "webhooks.manage",
    operation_id = "get_webhook_endpoint",
    params(("id" = Uuid, Path, description = "Id of the endpoint.")),
    responses(
        (status = 200, description = "The endpoint.", body = Data<EndpointResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
    )
)]
async fn get_endpoint(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<EndpointResponse>, Error> {
    let endpoint = service.get(&tenant, &principal, id).await?;
    let delivery =
        service.last_deliveries(&tenant, &[id]).await?.remove(&id).map(LastDelivery::from);
    let version = endpoint.updated_at;
    let data =
        EndpointResponse { last_delivery: Some(delivery), ..EndpointResponse::from(endpoint) };
    Ok(Tagged { version, data })
}

/// Change a webhook endpoint, or turn it off and on.
///
/// Requires `webhooks.manage` at the endpoint's unit. Changing `url` or `events`, or turning it on, also needs the
/// `stream_permission` of every event it receives there and a recent sign-in (step-up); for an endpoint of one unit,
/// whoever does so becomes the person who answers for it (someone who entered from another tenant cannot:
/// `webhooks.owner_outside_tenant`). Changing only the description, or turning it off, keeps its owner.
#[endpoint(
    patch,
    path = "/{id}",
    permission = "webhooks.manage",
    operation_id = "update_webhook_endpoint",
    params(("id" = Uuid, Path, description = "Id of the endpoint."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateEndpointRequest,
    responses(
        (status = 200, description = "The changed endpoint.", body = Data<EndpointResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in, or the sign-in is not recent (changing `url` or `events`, or turning the endpoint on): code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`, or the `stream_permission` or `personal_permission` of a subscribed event (see `GET /api/v1/kernel/modules`), code `permission_denied`; or held only at other units, code `org_out_of_scope`; or you entered from another tenant and the endpoint belongs to one unit, code `webhooks.owner_outside_tenant`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid — e.g. the address is not `https://` or an event name is unknown; `errors` lists every problem.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn update_endpoint(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateEndpointRequest>,
) -> Result<Tagged<EndpointResponse>, Error> {
    // Đổi nơi nhận, đổi event nhận hay bật lại điểm nhận: như tạo mới, phiên vừa xác nhận lại. Đổi mô tả, tắt thì không.
    if input.url.is_some() || input.events.is_some() || input.disabled == Some(false) {
        principal.require_fresh(&WEBHOOKS_MANAGE)?;
    }
    let changes = EndpointChanges {
        url: input.url,
        description: input.description,
        events: input.events,
        disabled: input.disabled,
    };
    let expected = if_match.expected()?;
    let endpoint = service.update(&tenant, &principal, id, changes, expected).await?;
    Ok(Tagged { version: endpoint.updated_at, data: endpoint.into() })
}

/// Delete a webhook endpoint and its delivery history.
///
/// Requires `webhooks.manage`. Pending retries are dropped.
#[endpoint(
    delete,
    path = "/{id}",
    permission = "webhooks.manage",
    operation_id = "delete_webhook_endpoint",
    params(("id" = Uuid, Path, description = "Id of the endpoint.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
    )
)]
async fn delete_endpoint(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    service.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Replace the signing secret of an endpoint.
///
/// Requires `webhooks.manage` and a recent sign-in (step-up), as creating an endpoint does. The old
/// secret stops working at once: update the receiver right after. The new secret is shown only once.
#[endpoint(
    post,
    path = "/{id}/secret",
    permission = "webhooks.manage",
    operation_id = "rotate_webhook_secret",
    params(("id" = Uuid, Path, description = "Id of the endpoint.")),
    responses(
        (status = 200, description = "The new secret.", body = Data<SecretResponse>),
        (status = 401, description = "Not signed in, or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
    )
)]
async fn rotate_secret(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Data<SecretResponse>>, Error> {
    // Như tạo endpoint: secret mới trả cho người gọi và secret cũ thôi dùng ngay (mọi lần gửi hỏng tới khi bên
    // nhận đổi) — một phiên cũ bị chiếm không được làm.
    principal.require_fresh(&WEBHOOKS_MANAGE)?;
    let secret = service.rotate_secret(&tenant, &principal, id).await?;
    Ok(NoStore(Data { data: SecretResponse { secret } }))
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
    principal.require(&WEBHOOKS_MANAGE)?;
    let page = service.deliveries(&tenant, &principal, id, &PageRequest::try_from(query)?).await?;
    Ok(page.map(DeliveryResponse::from))
}

/// Which deliveries to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeliveriesFilter {
    /// `pending`, `succeeded`, `failed` or `sandboxed`.
    #[param(example = "failed")]
    status: Option<String>,
    /// Only deliveries to this endpoint.
    endpoint_id: Option<Uuid>,
}

/// List the deliveries of every endpoint, e.g. the failed ones.
///
/// Requires `webhooks.manage`; only deliveries to endpoints you manage. Newest first unless `order=asc`. Kept for
/// 30 days.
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
        (status = 422, description = "`status` or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_all_deliveries(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
    Query(filter): Query<DeliveriesFilter>,
) -> Result<Page<DeliveryResponse>, Error> {
    principal.require(&WEBHOOKS_MANAGE)?;
    let page = service
        .all_deliveries(
            &tenant,
            &principal,
            filter.status.as_deref(),
            filter.endpoint_id,
            &PageRequest::try_from(query)?,
        )
        .await?;
    Ok(page.map(DeliveryResponse::from))
}

/// Send a delivery again.
///
/// Requires `webhooks.manage`. Reopens a delivery that succeeded or failed for good and sends it
/// again with the same body and `webhook-id` (receivers can drop it if they already handled it),
/// retrying as usual. Recorded in the audit log.
#[endpoint(
    post,
    path = "/deliveries/{id}/redeliver",
    permission = "webhooks.manage",
    operation_id = "redeliver_webhook",
    params(("id" = Uuid, Path, description = "Id of the delivery.")),
    responses(
        (status = 202, description = "Queued; the delivery is `pending` again.", body = Data<DeliveryResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No delivery to an endpoint you manage has this id; code `webhooks.delivery_not_found`.", body = Problem),
        (status = 409, description = "The delivery is still being sent or retried; code `webhooks.delivery_in_progress`.", body = Problem),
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

/// Which deliveries to list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveriesInput {
    /// `pending`, `succeeded`, `failed` or `sandboxed`.
    status: Option<String>,
    /// Only deliveries to this endpoint.
    endpoint_id: Option<Uuid>,
    /// 1 to 200; 50 by default.
    limit: Option<u32>,
    /// `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// The delivery to send again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RedeliverInput {
    /// Id of the delivery.
    id: Uuid,
}

/// Tool MCP của module, gọi cùng service với REST.
pub(crate) fn tools(service: Arc<WebhookService>) -> Vec<autoxide_kernel::mcp::Tool> {
    use autoxide_kernel::mcp::Tool;
    let list = service.clone();
    vec![
        Tool::new(
            "list_deliveries",
            "List webhook deliveries of every endpoint you manage, newest first; filter by `status` \
             (`pending`, `succeeded`, `failed`, `sandboxed`) or `endpoint_id`.",
            move |tenant: TenantContext, principal: Principal, input: DeliveriesInput| {
                let service = list.clone();
                async move {
                    let page = PageRequest::try_from(
                        PageQuery::new(
                            input.limit.map(|limit| limit.to_string()),
                            input.cursor,
                            None,
                        )
                        .with_count(input.count.unwrap_or(false)),
                    )?;
                    let page = service
                        .all_deliveries(
                            &tenant,
                            &principal,
                            input.status.as_deref(),
                            input.endpoint_id,
                            &page,
                        )
                        .await?;
                    Ok::<Page<DeliveryResponse>, Error>(page.map(DeliveryResponse::from))
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "redeliver",
            "Send a webhook delivery that succeeded or failed again, with the same body and \
             `webhook-id`. Refused while it is still being sent.",
            move |tenant: TenantContext, principal: Principal, input: RedeliverInput| {
                let service = service.clone();
                async move {
                    let delivery = service.redeliver(&tenant, &principal, input.id).await?;
                    Ok::<DeliveryResponse, Error>(DeliveryResponse::from(delivery))
                }
            },
        )
        .open_world()
        .requires(WEBHOOKS_MANAGE),
    ]
}
