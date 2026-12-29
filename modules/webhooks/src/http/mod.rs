//! Endpoint REST của module `webhooks`, dưới `/api/v1/webhooks`. Mọi endpoint cần
//! permission `webhooks.manage`; service kiểm phạm vi nhánh (xem `scope`).

use autoxide_kernel::time::Timestamp;
use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::NoStore;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::permissions::WEBHOOKS_MANAGE;
use crate::service::{Endpoint, EndpointChanges, NewEndpoint, WebhookService};

mod deliveries;
mod tools;

pub(crate) use tools::tools;

pub(crate) fn routes(service: Arc<WebhookService>) -> Routes {
    routes![
        list_event_types,
        get_event_example,
        list_endpoints,
        create_endpoint,
        get_endpoint,
        update_endpoint,
        delete_endpoint,
        rotate_secret
    ]
    .with_state(service.clone())
    .merge(deliveries::routes(service))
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
    #[schema(example = "notes.note_created_v2")]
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
    /// Event names it receives; `<module>.*` means every event of that module, `*` every event.
    #[schema(example = json!(["auth.user_created", "auth.user_deleted"]))]
    events: Vec<String>,
    /// When it was turned off; `null` while it receives events.
    disabled_at: Option<Timestamp>,
    /// Why the server turned it off: `delivery_failing` (no delivery succeeded for 5 days, or the tenant's `webhooks.pause_after_days`, after one failed for good; turn it on, then
    /// send what was missed with `POST /api/v1/webhooks/{id}/recover`), `owner_unavailable` (the person who answers
    /// for this unit's endpoint no longer has an account), `permission_lost` (they can no longer receive its events),
    /// `insecure_url` (the address is `http://` and the server no longer allows it, `AUTOXIDE_WEBHOOKS_ALLOW_HTTP`
    /// is off: send an `https://` `url` while turning it on, then `recover` and `replay-skipped`), `endpoint_gone` (the
    /// receiver answered 410 Gone: turn it on once the address takes deliveries again), `creator_outside_tenant`
    /// (the upgrade from 0.9 stopped it: someone from outside the tenant, such as a person of its former parent tenant or
    /// support, set it up; check the address before turning it on) or `credential_revoked`
    /// (the API key or app approval used to create, point or turn it on last was revoked or can no longer be used:
    /// the tenant's plan no longer allows API keys, or the key has the old `axk_` format — also for an endpoint of
    /// the whole tenant; once the plan allows API keys again, turn the endpoint on). `null` when a person turned it off, or
    /// while it is on. Turning it on again makes you the person who answers for it.
    paused_reason: Option<String>,
    /// The unit whose events it receives (its own and those of the units below it); `null`: an endpoint of the
    /// whole tenant, receiving every unit's events.
    org_id: Option<Uuid>,
    /// Names of the extra headers sent with each request (lowercase). Their values are never shown: set them again
    /// to change them.
    #[schema(example = json!(["authorization"]))]
    header_names: Vec<String>,
    /// The newest delivery to this endpoint; `null` when nothing was sent yet. Only in the list
    /// and when reading one endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_delivery: Option<Option<LastDelivery>>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the endpoint (it changes with every edit): the `ETag` of the REST responses. Send it back as `version`
    /// (MCP tools) or `If-Match` (REST) when changing or deleting the endpoint.
    #[schema(example = "1795000000000000")]
    version: String,
}

/// The newest delivery to an endpoint.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LastDelivery {
    id: Uuid,
    #[schema(example = "auth.user_created")]
    event_name: String,
    /// `pending` (sending or waiting for a retry), `succeeded` or `failed` (gave up)
    /// — the same values as a delivery's `status`.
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
            header_names: endpoint.header_names,
            last_delivery: None,
            created_at: endpoint.created_at,
            updated_at: endpoint.updated_at,
            version: autoxide_kernel::version::etag(endpoint.updated_at)
                .trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_owned(),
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
    /// Event names to receive (see `GET /api/v1/webhooks/events`), `<module>.*` for every event of a module (e.g.
    /// `auth.*`, including ones added later), or `["*"]` for every event.
    #[schema(example = json!(["auth.user_created"]))]
    events: Vec<String>,
    /// The unit whose events it receives (that unit and the units below it), where you hold `webhooks.manage`
    /// and the events' `stream_permission`. Omitted: the whole tenant when you manage webhooks for the whole
    /// tenant, otherwise the only unit where you do (required when there are several). Events that name no unit
    /// reach only endpoints of the whole tenant.
    org_id: Option<Uuid>,
    /// Extra headers sent with each request, e.g. a token the receiver checks: at most 10, names as in HTTP (any
    /// case, stored lowercase), values up to 1024 visible ASCII characters. Headers the server sets itself cannot be
    /// given (`webhook-*`, `content-type`, `user-agent`, `traceparent`, `autoxide-*`…). Values are stored encrypted
    /// and never shown again. Changing `url` to another host (or scheme, or port) without giving `headers` again
    /// drops them, so a receiver's token never reaches another server.
    #[serde(default)]
    #[schema(write_only, example = json!({"Authorization": "Bearer EXAMPLE-receiver-token"}))]
    headers: BTreeMap<String, String>,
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
    /// Replaces every extra header (`{}` removes them all); same rules as when creating. Omitted while `url` moves
    /// to another host, scheme or port: the headers are dropped.
    #[schema(write_only, example = json!({"Authorization": "Bearer EXAMPLE-receiver-token"}))]
    headers: Option<BTreeMap<String, String>>,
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
    principal.may_attempt(&WEBHOOKS_MANAGE)?;
    event_type_page(&service, &principal, language, &PageRequest::try_from(page)?)
}

/// Một trang kiểu event — dùng chung cho REST và tool MCP.
fn event_type_page(
    service: &WebhookService,
    principal: &Principal,
    language: autoxide_kernel::i18n::Language,
    page: &PageRequest,
) -> Result<Page<EventTypeResponse>, Error> {
    principal.may_attempt(&WEBHOOKS_MANAGE)?;
    // Sổ event do các module khai trong code, không nằm trong database: `page_of` theo tên (duy nhất).
    // Event chỉ tới người nhận (`EventInfo::to_recipient`) không bao giờ đi webhook: không liệt kê.
    let events = service
        .event_catalog()
        .iter()
        .filter(|event| !event.is_for_recipient())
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
    page_of(events, |event: &EventTypeResponse| event.name.clone(), page)
}

/// An example of the body sent for one kind of event.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EventExampleResponse {
    #[schema(example = "auth.user_created")]
    name: String,
    /// A body exactly as an endpoint receives it for this event (`type`, `timestamp`, `data`), with
    /// `data.payload` filled from the event's payload schema (example values, every field present). Not signed.
    #[schema(value_type = Object)]
    body: serde_json::Value,
}

/// Get an example body for one kind of event, to test a receiver.
///
/// Requires `webhooks.manage`. Built from the event's payload schema (`payload_schema` in
/// `GET /api/v1/webhooks/events`), so it always matches what is sent: every field is present with an example value.
/// To have a signed request reach your endpoint, use `POST /api/v1/webhooks/{id}/test`.
#[endpoint(
    get,
    path = "/events/{name}/example",
    permission = "webhooks.manage",
    operation_id = "get_webhook_event_example",
    params(("name" = String, Path, description = "Name of the event, e.g. `auth.user_created`.")),
    responses(
        (status = 200, description = "The example body.", body = Data<EventExampleResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No event has this name; code `webhooks.event_not_found`.", body = Problem),
    )
)]
async fn get_event_example(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(name): Path<String>,
) -> Result<Data<EventExampleResponse>, Error> {
    event_example(&service, &tenant, &principal, name).map(|data| Data { data })
}

/// Mẫu của event `name` — dùng chung cho REST và tool MCP.
fn event_example(
    service: &WebhookService,
    tenant: &TenantContext,
    principal: &Principal,
    name: String,
) -> Result<EventExampleResponse, Error> {
    principal.may_attempt(&WEBHOOKS_MANAGE)?;
    match service.event_example(tenant, &name)? {
        Some(body) => Ok(EventExampleResponse { name, body }),
        None => Err(Error::not_found(
            "webhooks.event_not_found",
            "No event is named `{name}`; see `GET /api/v1/webhooks/events`.",
        )
        .with_param("name", name)),
    }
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
    principal.may_attempt(&WEBHOOKS_MANAGE)?;
    endpoint_page(&service, &tenant, &principal, filter.status, &PageRequest::try_from(query)?)
        .await
}

/// Một trang endpoint kèm lần gửi mới nhất của từng cái — dùng chung cho REST và tool MCP.
async fn endpoint_page(
    service: &WebhookService,
    tenant: &TenantContext,
    principal: &Principal,
    status: Option<EndpointStatus>,
    page: &PageRequest,
) -> Result<Page<EndpointResponse>, Error> {
    let active = status.map(|status| matches!(status, EndpointStatus::Active));
    let page = service.list(tenant, principal, active, page).await?;
    let ids: Vec<Uuid> = page.data.iter().map(|endpoint| endpoint.id).collect();
    let mut last = service.last_deliveries(tenant, &ids).await?;
    Ok(page.map(|endpoint| {
        let delivery = last.remove(&endpoint.id).map(LastDelivery::from);
        EndpointResponse { last_delivery: Some(delivery), ..EndpointResponse::from(endpoint) }
    }))
}

/// Create a webhook endpoint.
///
/// The plan may cap the endpoints a tenant keeps (limit `webhooks.endpoints`, paused and turned-off ones count):
/// past it the answer is `403 webhooks.endpoint_limit_exceeded`. Every tenant also stops at the server's cap
/// (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`, default 1000): `403 webhooks.endpoint_cap_reached`. Delete one to free a slot.
///
/// Requires `webhooks.manage` with a recent sign-in (step-up), and for each subscribed event its `stream_permission`
/// and, when its payload carries personal data, its `personal_permission` (`*`: all of them) — all at the endpoint's unit (`org_id`; the whole tenant for an
/// endpoint of the whole tenant). An endpoint of one unit receives only events of that unit and the units below it,
/// and only while you can still see them: if you lose the permissions, your account or the credential you used, the
/// server turns it off (`paused_reason`, event `webhooks.endpoint_paused`). From now on, every event it subscribes to is sent to
/// `url` as a signed `POST` (Standard Webhooks headers `webhook-id`,
/// `webhook-timestamp`, `webhook-signature`); answer with any 2xx within 10 seconds
/// (`AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS`).
/// Other answers are retried with growing delays (capped at one hour) for about a day and a half (50 attempts); a 429 or
/// 503 with `Retry-After` holds every delivery to the endpoint that long (at most one hour), and a 410 Gone turns the
/// endpoint off (`paused_reason` `endpoint_gone`) without retrying. The response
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
        (status = 403, description = "Missing permission `webhooks.manage`, or the `stream_permission` or `personal_permission` of a subscribed event (see `GET /api/v1/kernel/modules`), code `permission_denied`; or held only at other units than `org_id`, code `org_out_of_scope`; or a unit's endpoint asked by someone who entered from another tenant, code `webhooks.owner_outside_tenant`; or the tenant's plan already allows no more endpoints (limit `webhooks.endpoints`; paused and turned-off ones count), code `webhooks.endpoint_limit_exceeded` with `used` and `max`; or the tenant already keeps the server's maximum (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`), code `webhooks.endpoint_cap_reached` with `max`.", body = Problem),
        (status = 422, description = "A value is invalid — e.g. the address is not `https://`, an event name is unknown (`errors` lists every problem); or `org_id` is missing while you manage webhooks in several units (`org_required`).", body = Problem),
    )
)]
async fn create_endpoint(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateEndpointRequest>,
) -> Result<NoStore<Created<CreatedEndpointResponse>>, Error> {
    let (path, data) = create_endpoint_for(&service, &tenant, &principal, input).await?;
    // Secret chỉ trả một lần: `Cache-Control: no-store` — proxy không giữ, lớp idempotency không lưu.
    Ok(NoStore(Created::new(path, data)))
}

/// Tạo endpoint và dựng câu trả lời (kèm secret) — dùng chung cho REST và tool MCP. Trả đường dẫn của endpoint mới.
async fn create_endpoint_for(
    service: &WebhookService,
    tenant: &TenantContext,
    principal: &Principal,
    input: CreateEndpointRequest,
) -> Result<(String, CreatedEndpointResponse), Error> {
    // Điểm nhận mới là một chương trình nhận dữ liệu cá nhân: phiên vừa xác nhận lại (step-up).
    principal.require_fresh(&WEBHOOKS_MANAGE)?;
    let input = NewEndpoint {
        url: input.url,
        description: input.description,
        events: input.events,
        org_id: input.org_id,
        headers: input.headers,
    };
    let created = service.create(tenant, principal, input).await?;
    let path = format!("/webhooks/{}", created.endpoint.id);
    let data =
        CreatedEndpointResponse { secret: created.secret, endpoint: created.endpoint.into() };
    Ok((path, data))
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
    endpoint_detail(&service, &tenant, &principal, id).await
}

/// Một endpoint kèm lần gửi mới nhất (và phiên bản cho `ETag`) — dùng chung cho REST và tool MCP.
async fn endpoint_detail(
    service: &WebhookService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<Tagged<EndpointResponse>, Error> {
    let endpoint = service.get(tenant, principal, id).await?;
    let delivery =
        service.last_deliveries(tenant, &[id]).await?.remove(&id).map(LastDelivery::from);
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
        (status = 422, description = "A value is invalid — e.g. the address is not `https://` or an event name is unknown, or you turn the endpoint on while its stored address is no longer allowed by the server settings (e.g. `http://` once `AUTOXIDE_WEBHOOKS_ALLOW_HTTP` is off, or a private address): send a new `url` with it; `errors` lists every problem.", body = Problem),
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
    let endpoint =
        update_endpoint_for(&service, &tenant, &principal, id, input, if_match.expected()?).await?;
    Ok(Tagged { version: endpoint.updated_at, data: endpoint.into() })
}

/// Đổi endpoint — dùng chung cho REST và tool MCP.
async fn update_endpoint_for(
    service: &WebhookService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    input: UpdateEndpointRequest,
    expected: Option<Timestamp>,
) -> Result<Endpoint, Error> {
    // Đổi nơi nhận, đổi event nhận hay bật lại điểm nhận: như tạo mới, phiên vừa xác nhận lại. Đổi mô tả, tắt thì không.
    if input.url.is_some() || input.events.is_some() || input.disabled == Some(false) {
        principal.require_fresh(&WEBHOOKS_MANAGE)?;
    }
    let changes = EndpointChanges {
        url: input.url,
        description: input.description,
        events: input.events,
        disabled: input.disabled,
        headers: input.headers,
    };
    service.update(tenant, principal, id, changes, expected).await
}

/// Delete a webhook endpoint and its delivery history.
///
/// Requires `webhooks.manage`. Pending retries are dropped. When an AI agent calls it, a person must approve first.
#[endpoint(
    delete,
    path = "/{id}",
    permission = "webhooks.manage",
    operation_id = "delete_webhook_endpoint",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the endpoint."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the endpoint is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage` at the endpoint's unit, code `permission_denied`; or the unit is not active, code `org_frozen`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the endpoint changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_endpoint(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    service.delete(&tenant, &principal, id, if_match.expected()?).await?;
    Ok(NoContent)
}

/// How to replace a signing secret.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RotateSecretRequest {
    /// For how many hours (0 to 72) the old secret keeps signing every request too, next to the new one, so the
    /// receiver can switch to the new secret without losing a delivery. `0` (the default) stops the old secret at
    /// once: use it when the secret leaked.
    #[serde(default)]
    #[schema(example = 24, maximum = 72)]
    keep_previous_hours: u32,
}

/// Replace the signing secret of an endpoint.
///
/// Requires `webhooks.manage` and a recent sign-in (step-up), as creating an endpoint does. Without a body, or with
/// `keep_previous_hours: 0`, the old secret stops working at once: update the receiver right after. With
/// `keep_previous_hours`, each request carries two signatures in `webhook-signature` until then (Standard Webhooks
/// allows several), so the receiver may switch at any time in between. The new secret is shown only once.
#[endpoint(
    post,
    path = "/{id}/secret",
    permission = "webhooks.manage",
    operation_id = "rotate_webhook_secret",
    params(("id" = Uuid, Path, description = "Id of the endpoint.")),
    request_body(content = Option<RotateSecretRequest>, description = "Optional; without it the old secret stops at once."),
    responses(
        (status = 200, description = "The new secret.", body = Data<SecretResponse>),
        (status = 401, description = "Not signed in, or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `webhooks.manage` at the endpoint's unit, code `permission_denied`; or the unit is not active, code `org_frozen`.", body = Problem),
        (status = 404, description = "No endpoint you manage has this id; code `webhooks.endpoint_not_found`.", body = Problem),
        (status = 422, description = "`keep_previous_hours` is above 72; see `errors`.", body = Problem),
    )
)]
async fn rotate_secret(
    State(service): State<Arc<WebhookService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    input: Option<ValidJson<RotateSecretRequest>>,
) -> Result<NoStore<Data<SecretResponse>>, Error> {
    let keep = input.map(|ValidJson(input)| input.keep_previous_hours).unwrap_or_default();
    let secret = rotate_secret_for(&service, &tenant, &principal, id, keep).await?;
    Ok(NoStore(Data { data: secret }))
}

/// Xoay secret — dùng chung cho REST và tool MCP.
async fn rotate_secret_for(
    service: &WebhookService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    keep_previous_hours: u32,
) -> Result<SecretResponse, Error> {
    // Như tạo endpoint: secret mới trả cho người gọi (và secret cũ thôi dùng, ngay hay sau thời gian chồng) — một
    // phiên cũ bị chiếm không được làm.
    principal.require_fresh(&WEBHOOKS_MANAGE)?;
    let secret = service.rotate_secret(tenant, principal, id, keep_previous_hours).await?;
    Ok(SecretResponse { secret })
}
