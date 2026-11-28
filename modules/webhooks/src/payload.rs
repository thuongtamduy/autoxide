// Thân webhook gửi đi và phần `webhooks` của tài liệu OpenAPI (bước 71 G7, D-20261126-contract-versioning): một
// kiểu dữ liệu vừa để dựng thân (serde) vừa để khai schema (utoipa), nên tài liệu không lệch khỏi thứ thật sự gửi.

use autoxide_kernel::event::Delivered;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa::openapi::path::{HttpMethod, OperationBuilder, ParameterBuilder, ParameterIn};
use utoipa::openapi::request_body::RequestBodyBuilder;
use utoipa::openapi::schema::{ObjectBuilder, Type};
use utoipa::openapi::{
    ContentBuilder, OpenApi, PathItem, PathsBuilder, Ref, Required, ResponseBuilder,
};
use uuid::Uuid;

/// The name of the webhook in the OpenAPI document's `webhooks` section.
const WEBHOOK_NAME: &str = "event";

/// One event sent to a webhook endpoint (Standard Webhooks payload: `type`, `timestamp`, `data`). The body is
/// signed: verify `webhook-signature` over `webhook-id.webhook-timestamp.body` with the endpoint's secret
/// before trusting it.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct WebhookEvent<'a> {
    /// The event name, `<module>.<action>` (e.g. `auth.user_created`); the list is at
    /// `GET /api/v1/webhooks/events`.
    #[serde(rename = "type")]
    #[schema(example = "auth.user_created")]
    kind: &'a str,
    /// When the event happened (UTC, RFC 3339).
    timestamp: Timestamp,
    data: WebhookEventData<'a>,
}

/// The event itself.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct WebhookEventData<'a> {
    /// The event's id: the same event delivered twice (a retry) has the same id - process it once.
    id: Uuid,
    /// The module that emitted it.
    #[schema(example = "auth")]
    module: &'a str,
    /// The changed record, `<kind>:<id>`, if any.
    #[schema(example = "auth.user:0193e3a4-7b1c-7f00-9a51-6f2b8c0d4e11")]
    subject: Option<&'a str>,
    actor: WebhookActor,
    /// The event's own data (usually an object); its fields depend on `type`.
    #[schema(value_type = serde_json::Value)]
    payload: &'a serde_json::Value,
}

/// Who caused the event.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct WebhookActor {
    /// The signed-in user, if any.
    user_id: Option<Uuid>,
    /// The API key used, if any.
    api_key_id: Option<Uuid>,
    /// `user`, `system`, `public` or another kind of caller.
    #[schema(example = "user")]
    kind: &'static str,
}

impl<'a> WebhookEvent<'a> {
    pub(crate) fn of(event: &'a Delivered) -> Self {
        WebhookEvent {
            kind: &event.name,
            timestamp: event.occurred_at,
            data: WebhookEventData {
                id: event.id,
                module: event.module,
                subject: event.subject.as_deref(),
                actor: WebhookActor {
                    user_id: event.actor.user_id,
                    api_key_id: event.actor.api_key_id,
                    kind: event.actor.kind(),
                },
                payload: &event.payload,
            },
        }
    }
}

/// Declares the request Autoxide sends to webhook endpoints in `openapi`'s `webhooks` section, with its
/// schemas.
pub(crate) fn document(openapi: &mut OpenApi) {
    let mut schemas = vec![(
        <WebhookEvent as utoipa::ToSchema>::name().into_owned(),
        <WebhookEvent as utoipa::PartialSchema>::schema(),
    )];
    <WebhookEvent as utoipa::ToSchema>::schemas(&mut schemas);
    let components = openapi.components.get_or_insert_default();
    for (name, schema) in schemas {
        components.schemas.entry(name).or_insert(schema);
    }
    let header = |name: &str, description: &str| {
        ParameterBuilder::new()
            .name(name)
            .parameter_in(ParameterIn::Header)
            .required(Required::True)
            .description(Some(description))
            .schema(Some(ObjectBuilder::new().schema_type(Type::String)))
            .build()
    };
    let operation = OperationBuilder::new()
        .summary(Some("An event sent to a webhook endpoint."))
        .description(Some(
            "Autoxide POSTs each event an endpoint subscribed to, signed as Standard Webhooks. Answer \
             any 2xx within `AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS` (10 by default) to acknowledge it; \
             any other answer, or none, is retried with backoff up to 12 attempts. The same event can \
             arrive more than once: process `data.id` once.",
        ))
        .operation_id(Some("webhooks_event"))
        .tag("webhooks")
        .parameter(header(
            "webhook-id",
            "The message id; the same on every retry of one delivery.",
        ))
        .parameter(header("webhook-timestamp", "When this attempt was signed, Unix seconds."))
        .parameter(header(
            "webhook-signature",
            "`v1,<base64 HMAC-SHA256>` of `webhook-id.webhook-timestamp.body` with the endpoint's \
             secret (`whsec_…`).",
        ))
        .request_body(Some(
            RequestBodyBuilder::new()
                .required(Some(Required::True))
                .content(
                    "application/json",
                    ContentBuilder::new()
                        .schema(Some(Ref::from_schema_name(
                            <WebhookEvent as utoipa::ToSchema>::name(),
                        )))
                        .build(),
                )
                .build(),
        ))
        .response(
            "2XX",
            ResponseBuilder::new().description("Received; the delivery is marked succeeded."),
        )
        .response(
            "default",
            ResponseBuilder::new().description("Not received; the delivery is retried later."),
        )
        .build();
    let webhooks =
        PathsBuilder::new().path(WEBHOOK_NAME, PathItem::new(HttpMethod::Post, operation)).build();
    openapi.webhooks = Some(webhooks);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhooks_khai_than_va_schema() {
        let mut openapi = OpenApi::default();
        document(&mut openapi);
        let value = serde_json::to_value(&openapi).unwrap();
        let operation = &value["webhooks"]["event"]["post"];
        assert_eq!(
            operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/WebhookEvent"
        );
        assert_eq!(operation["parameters"].as_array().unwrap().len(), 3);
        let schemas = &value["components"]["schemas"];
        for name in ["WebhookEvent", "WebhookEventData", "WebhookActor"] {
            assert!(schemas.get(name).is_some(), "{name}");
        }
        assert_eq!(
            schemas["WebhookEvent"]["required"],
            serde_json::json!(["type", "timestamp", "data"])
        );
    }
}
