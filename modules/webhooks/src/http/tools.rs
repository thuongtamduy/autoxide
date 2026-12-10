//! Tool MCP của module, gọi cùng service (và cùng cách dựng câu trả lời) với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::deliveries::{
    AttemptResponse, DeliveryDetailResponse, DeliveryResponse, RecoverResponse,
};
use super::{EndpointStatus, EventExampleResponse, endpoint_page, event_example};
use crate::permissions::WEBHOOKS_MANAGE;
use crate::service::WebhookService;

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
    count: Option<bool>,
) -> Result<PageRequest, Error> {
    PageRequest::try_from(
        PageQuery::new(limit.map(|limit| limit.to_string()), cursor, None)
            .with_count(count.unwrap_or(false)),
    )
}

pub(crate) fn tools(service: Arc<WebhookService>) -> Vec<Tool> {
    let (endpoints, list, get, test, recover) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    let (attempts, example) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_attempts",
            "List every attempt to send one webhook delivery, newest first: when, the HTTP status, how long it took \
             (`duration_ms`) and why it failed.",
            move |tenant: TenantContext, principal: Principal, input: AttemptsInput| {
                let service = attempts.clone();
                async move {
                    let page = page(input.limit, input.cursor, input.count)?;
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
            "List the webhook endpoints you manage, newest first, each with its newest delivery; filter by \
             `status` (`active`, `disabled`). Never shows secrets.",
            move |tenant: TenantContext, principal: Principal, input: EndpointsInput| {
                let service = endpoints.clone();
                async move {
                    let page = page(input.limit, input.cursor, input.count)?;
                    endpoint_page(&service, &tenant, &principal, input.status, &page).await
                }
            },
        )
        .requires(WEBHOOKS_MANAGE)
        .read_only(),
        Tool::new(
            "list_deliveries",
            "List webhook deliveries of every endpoint you manage, newest first; filter by `status` \
             (`pending`, `succeeded`, `failed`, `sandboxed`) or `endpoint_id`.",
            move |tenant: TenantContext, principal: Principal, input: DeliveriesInput| {
                let service = list.clone();
                async move {
                    let page = page(input.limit, input.cursor, input.count)?;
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
            "get_delivery",
            "Get one webhook delivery with the exact body sent (`payload`) and the start of the endpoint's last \
             answer (`response_body`), to see why it failed.",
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
            "redeliver",
            "Send a webhook delivery that succeeded or failed again, with the same body and \
             `webhook-id`. Refused while it is still being sent.",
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
