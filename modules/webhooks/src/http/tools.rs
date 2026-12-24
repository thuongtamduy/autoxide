//! Tool MCP của module, gọi cùng service (và cùng cách dựng câu trả lời) với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, Tool};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use super::deliveries::{
    AttemptResponse, DeliveryDetailResponse, DeliveryResponse, RecoverResponse,
};
use super::{
    CreateEndpointRequest, CreatedEndpointResponse, EndpointResponse, EndpointStatus,
    EventExampleResponse, EventTypeResponse, SecretResponse, UpdateEndpointRequest,
    create_endpoint_for, endpoint_detail, endpoint_page, event_example, event_type_page,
    rotate_secret_for, update_endpoint_for,
};
use crate::permissions::WEBHOOKS_MANAGE;
use crate::service::{DeliveryFilter, WebhookService};

/// Which deliveries to list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveriesInput {
    /// `pending`, `succeeded`, `failed`, `sandboxed` or `skipped`.
    status: Option<String>,
    /// Only deliveries to this endpoint.
    endpoint_id: Option<Uuid>,
    /// Only deliveries of this event kind, e.g. `auth.user_created` (exact name).
    event_name: Option<String>,
    /// Only deliveries created at or after this moment (UTC, RFC 3339).
    from: Option<Timestamp>,
    /// Only deliveries created before this moment (UTC, RFC 3339); must be after `from`.
    to: Option<Timestamp>,
    /// 1 to 200; 50 by default.
    limit: Option<u32>,
    /// `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Which endpoints to list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EndpointsInput {
    /// `active`: only endpoints that receive events; `disabled`: only turned-off ones.
    #[schema(inline)]
    status: Option<EndpointStatus>,
    /// 1 to 200; 50 by default.
    limit: Option<u32>,
    /// `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// One delivery.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryInput {
    /// Id of the delivery.
    id: Uuid,
}

/// The attempts of one delivery.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AttemptsInput {
    /// Id of the delivery.
    delivery_id: Uuid,
    /// 1 to 200; 50 by default.
    limit: Option<u32>,
    /// `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// One kind of event.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EventInput {
    /// Name of the event, e.g. `auth.user_created`.
    name: String,
}

/// One endpoint.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EndpointInput {
    /// Id of the endpoint.
    id: Uuid,
}

/// Failed deliveries of one endpoint to send again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecoverInput {
    /// Id of the endpoint.
    id: Uuid,
    /// Send again the failed deliveries created from this moment on (UTC, RFC 3339).
    since: Timestamp,
}

/// Trang theo tham số của tool (cùng `limit` / `cursor` / `count` như REST).
fn page(
    limit: Option<u32>,
    cursor: Option<String>,
    order: Option<String>,
    count: Option<bool>,
) -> Result<PageRequest, Error> {
    PageRequest::try_from(
        PageQuery::new(limit.map(|limit| limit.to_string()), cursor, order)
            .with_count(count.unwrap_or(false)),
    )
}

/// Trang theo tên (`asc` mặc định), như `NaturalOrderPageQuery` của REST.
fn natural_page(
    limit: Option<u32>,
    cursor: Option<String>,
    order: Option<String>,
    count: Option<bool>,
) -> Result<PageRequest, Error> {
    PageRequest::try_from(
        NaturalOrderPageQuery::new(limit.map(|limit| limit.to_string()), cursor, order)
            .with_count(count.unwrap_or(false)),
    )
}

/// Which page of the event kinds to list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EventTypesInput {
    /// 1 to 200; 50 by default.
    limit: Option<u32>,
    /// `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (by name, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// An endpoint to change: omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateEndpointInput {
    /// Id of the endpoint.
    id: Uuid,
    /// New address: an `https://` address, up to 2048 characters.
    url: Option<String>,
    /// New description, up to 200 characters.
    description: Option<String>,
    /// Event names to receive (see `list_event_types`), `<module>.*` for every event of a module, or `["*"]` for every
    /// event; replaces the list.
    events: Option<Vec<String>>,
    /// `true` stops sending to it (pending retries are dropped); `false` starts again.
    disabled: Option<bool>,
    /// Replaces every extra header (`{}` removes them all); omitted while `url` moves to another host, scheme or
    /// port: the headers are dropped.
    #[schema(write_only)]
    headers: Option<std::collections::BTreeMap<String, String>>,
    /// The `version` of the endpoint you read. When given, the change is made only if nobody changed the endpoint
    /// since (error `precondition_failed`: get it again and retry). `*` changes it whatever its version. Omit to
    /// overwrite without checking.
    version: Option<String>,
}

/// An endpoint to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteEndpointInput {
    /// Id of the endpoint.
    id: Uuid,
    /// The `version` of the endpoint you read. When given, the endpoint is deleted only if nobody changed it since
    /// (error `precondition_failed`).
    version: Option<String>,
}

/// Phiên bản phải khớp từ tham số `version`: cùng cách đọc như header `If-Match` của REST; thiếu thì không kiểm.
fn expected(version: Option<&str>) -> Result<Option<Timestamp>, Error> {
    version.map_or(Ok(None), |version| IfMatch::from_value(version).expected())
}

impl From<UpdateEndpointInput> for UpdateEndpointRequest {
    fn from(input: UpdateEndpointInput) -> Self {
        UpdateEndpointRequest {
            url: input.url,
            description: input.description,
            events: input.events,
            disabled: input.disabled,
            headers: input.headers,
        }
    }
}

/// An endpoint's signing secret to replace.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RotateSecretInput {
    /// Id of the endpoint.
    id: Uuid,
    /// For how many hours (0 to 72) the old secret keeps signing every request next to the new one. `0` (the
    /// default) stops the old secret at once: use it when the secret leaked.
    #[serde(default)]
    #[schema(maximum = 72)]
    keep_previous_hours: u32,
}

pub(crate) fn tools(service: Arc<WebhookService>) -> Vec<Tool> {
    let (endpoints, list, get, test, recover) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    let (attempts, example, replay) = (service.clone(), service.clone(), service.clone());
    let (types, one, create, update, delete, rotate) = (
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
    );
    vec![
        Tool::new(
            "list_event_types",
            "List the kinds of events a webhook endpoint can subscribe to, by name (`order`: `desc` \
             to reverse), each with its description and the JSON Schema of its payload.",
            move |_: TenantContext, principal: Principal, input: EventTypesInput| {
                let service = types.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    event_type_page(
                        &service,
                        &principal,
                        autoxide_kernel::i18n::Language::En,
                        &page,
                    )
                    .map(|page: Page<EventTypeResponse>| page)
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "get_endpoint",
            "Get one webhook endpoint with its newest delivery (`last_delivery`). Never shows the secret.",
            move |tenant: TenantContext, principal: Principal, input: EndpointInput| {
                let service = one.clone();
                async move {
                    let endpoint = endpoint_detail(&service, &tenant, &principal, input.id).await?;
                    Ok::<EndpointResponse, Error>(endpoint.data)
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "create_endpoint",
            "Create a webhook endpoint: every event it subscribes to is then sent to `url` as a signed POST \
             (Standard Webhooks). Needs a recent sign-in (error `step_up_required`: confirm with `POST \
             /api/v1/auth/me/reauth`, then retry) and the `stream_permission` of every subscribed event. The \
             result carries the signing `secret`, shown only once: store it now; the result is never replayed \
             for a repeated call (calling again creates another endpoint).",
            move |tenant: TenantContext, principal: Principal, input: CreateEndpointRequest| {
                let service = create.clone();
                async move {
                    let (_, created) =
                        create_endpoint_for(&service, &tenant, &principal, input).await?;
                    Ok::<CreatedEndpointResponse, Error>(created)
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .returns_secret(),
        Tool::new(
            "update_endpoint",
            "Change a webhook endpoint (`url`, `description`, `events`, `headers`), or turn it off \
             (`disabled: true`, pending retries are dropped) and on (`disabled: false`). Omitted fields stay as \
             they are. Send the `version` you read so that you do not overwrite a change someone else made since \
             (`precondition_failed`). Changing `url` or `events`, or turning it on, needs a recent sign-in (error \
             `step_up_required`) and the `stream_permission` of every event it receives. Never shows the secret.",
            move |tenant: TenantContext, principal: Principal, input: UpdateEndpointInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(input.version.as_deref())?);
                    let endpoint = update_endpoint_for(
                        &service,
                        &tenant,
                        &principal,
                        id,
                        input.into(),
                        expected,
                    )
                    .await?;
                    Ok::<EndpointResponse, Error>(endpoint.into())
                }
            },
        )
        .idempotent()
        .requires(WEBHOOKS_MANAGE),
        Tool::new(
            "delete_endpoint",
            "Delete a webhook endpoint and its delivery history; pending retries are dropped. Cannot be undone. An AI agent needs a person's approval first \
             (error `approval_required`: ask for it with `DELETE /api/v1/webhooks/{id}`).",
            move |tenant: TenantContext, principal: Principal, input: DeleteEndpointInput| {
                let service = delete.clone();
                async move {
                    let expected = expected(input.version.as_deref())?;
                    service.delete(&tenant, &principal, input.id, expected).await?;
                    Ok::<Deleted, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(WEBHOOKS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "rotate_secret",
            "Replace the signing secret of a webhook endpoint. By default the old secret stops working at \
             once (update the receiver right after); with `keep_previous_hours` (0 to 72) requests carry \
             both signatures until then. Needs a recent sign-in (error `step_up_required`). The result carries \
             the new `secret`, shown only once: store it now; the result is never replayed for a repeated call.",
            move |tenant: TenantContext, principal: Principal, input: RotateSecretInput| {
                let service = rotate.clone();
                async move {
                    let secret = rotate_secret_for(
                        &service,
                        &tenant,
                        &principal,
                        input.id,
                        input.keep_previous_hours,
                    )
                    .await?;
                    Ok::<SecretResponse, Error>(secret)
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .returns_secret(),
        Tool::new(
            "list_attempts",
            "List every attempt to send one webhook delivery, newest first (`order`: `asc` for oldest first): when, the HTTP status, how long it took \
             (`duration_ms`) and why it failed.",
            move |tenant: TenantContext, principal: Principal, input: AttemptsInput| {
                let service = attempts.clone();
                async move {
                    let page = page(input.limit, input.cursor, input.order, input.count)?;
                    let page =
                        service.attempts(&tenant, &principal, input.delivery_id, &page).await?;
                    Ok::<Page<AttemptResponse>, Error>(page.map(AttemptResponse::from))
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "get_event_example",
            "Get an example webhook body for one kind of event (as an endpoint receives it, every payload field \
             filled from the event's schema), to test a receiver.",
            move |tenant: TenantContext, principal: Principal, input: EventInput| {
                let service = example.clone();
                async move {
                    event_example(&service, &tenant, &principal, input.name)
                        .map(|example: EventExampleResponse| example)
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "list_endpoints",
            "List the webhook endpoints you manage, newest first (`order`: `asc` for oldest first), each with its newest delivery; filter by \
             `status` (`active`, `disabled`). Never shows secrets.",
            move |tenant: TenantContext, principal: Principal, input: EndpointsInput| {
                let service = endpoints.clone();
                async move {
                    let page = page(input.limit, input.cursor, input.order, input.count)?;
                    endpoint_page(&service, &tenant, &principal, input.status, &page).await
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "list_deliveries",
            "List webhook deliveries of every endpoint you manage, newest first (`order`: `asc` for oldest \
             first); filter by `status` (`pending`, `succeeded`, `failed`, `sandboxed`, `skipped`), `endpoint_id`, \
             `event_name` and the creation time (`from` inclusive, `to` exclusive).",
            move |tenant: TenantContext, principal: Principal, input: DeliveriesInput| {
                let service = list.clone();
                async move {
                    let page = page(input.limit, input.cursor, input.order, input.count)?;
                    let filter = DeliveryFilter {
                        status: input.status,
                        endpoint_id: input.endpoint_id,
                        event_name: input.event_name,
                        from: input.from,
                        to: input.to,
                    };
                    let page = service.all_deliveries(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<DeliveryResponse>, Error>(page.map(DeliveryResponse::from))
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "get_delivery",
            "Get one webhook delivery with the exact body sent (`payload`) and the start of the endpoint's last \
             answer (`response_body`), to see why it failed; both are `null` once removed (kept 7 days by default \
             after the delivery ended).",
            move |tenant: TenantContext, principal: Principal, input: DeliveryInput| {
                let service = get.clone();
                async move {
                    let delivery = service.delivery(&tenant, &principal, input.id).await?;
                    Ok::<DeliveryDetailResponse, Error>(delivery.into())
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "send_test",
            "Send a `webhooks.test` event (no data) to one webhook endpoint, signed and retried like any other; \
             follow the returned delivery with `get_delivery`.",
            move |tenant: TenantContext, principal: Principal, input: EndpointInput| {
                let service = test.clone();
                async move {
                    let delivery = service.send_test(&tenant, &principal, input.id).await?;
                    Ok::<DeliveryResponse, Error>(delivery.into())
                }
            },
        )
        .open_world()
        .requires(WEBHOOKS_MANAGE),
        Tool::new(
            "recover_deliveries",
            "Queue again the failed deliveries of one webhook endpoint created since `since`, oldest first, at most \
             100 per call (`more`: call again). The endpoint must be on.",
            move |tenant: TenantContext, principal: Principal, input: RecoverInput| {
                let service = recover.clone();
                async move {
                    let recovered =
                        service.recover(&tenant, &principal, input.id, input.since).await?;
                    Ok::<RecoverResponse, Error>(recovered.into())
                }
            },
        )
        .open_world()
        .requires(WEBHOOKS_MANAGE),
        Tool::new(
            "replay_skipped",
            "Queue again the deliveries one webhook endpoint skipped while it was turned off (status `skipped`, body \
             still kept), oldest first, at most 100 per call (`more`: call again); never sends one twice. The endpoint \
             must be on. Needs a recent sign-in (error `step_up_required`). An AI agent needs a person's approval \
             first (error `approval_required`: ask for it with `POST /api/v1/webhooks/{id}/replay-skipped`).",
            move |tenant: TenantContext, principal: Principal, input: EndpointInput| {
                let service = replay.clone();
                async move {
                    let replayed = service.replay_skipped(&tenant, &principal, input.id).await?;
                    Ok::<RecoverResponse, Error>(replayed.into())
                }
            },
        )
        .idempotent()
        .open_world()
        .requires(WEBHOOKS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "redeliver",
            "Send a webhook delivery that succeeded or failed again, with the same body and \
             `webhook-id`. Refused while it is still being sent, for a `skipped` one (use `replay_skipped`) and once \
             its body was removed.",
            move |tenant: TenantContext, principal: Principal, input: DeliveryInput| {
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
