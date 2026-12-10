// Thân webhook gửi đi và phần `webhooks` của tài liệu OpenAPI: một
// kiểu dữ liệu vừa để dựng thân (serde) vừa để khai schema (`Schema` của kernel), nên tài liệu không lệch khỏi thứ thật sự gửi.

use autoxide_kernel::event::Delivered;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::http::Webhook;
use serde::Serialize;
use uuid::Uuid;

/// One event sent to a webhook endpoint (Standard Webhooks payload: `type`, `timestamp`, `data`, plus `sandbox`). The
/// body is signed: verify `webhook-signature` over `webhook-id.webhook-timestamp.body` with the endpoint's secret
/// before trusting it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct WebhookEvent<'a> {
    /// The event name, `<module>.<action>` (e.g. `auth.user_created`); the list is at
    /// `GET /api/v1/webhooks/events`.
    #[serde(rename = "type")]
    #[schema(example = "auth.user_created")]
    kind: &'a str,
    /// When the event happened (UTC, RFC 3339).
    timestamp: Timestamp,
    /// `true` when the event comes from a sandbox (test data, e.g. simulated payments): never act on it as real.
    /// Part of the signed body, unlike the `Autoxide-Sandbox` header, so trust this field.
    sandbox: bool,
    data: WebhookEventData<'a>,
}

/// The event itself.
#[derive(Debug, Serialize, Schema)]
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
    /// The event's own data (usually an object); its fields depend on `type`. The JSON Schema of each event's payload
    /// is `payload_schema` in `GET /api/v1/webhooks/events` (and `payload` in `docs/events.json`).
    #[schema(value_type = serde_json::Value)]
    payload: &'a serde_json::Value,
}

/// Who caused the event.
#[derive(Debug, Serialize, Schema)]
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
            sandbox: event.tenant.is_sandbox(),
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

/// The request Autoxide sends to webhook endpoints, for the OpenAPI document's `webhooks` section.
pub(crate) fn webhook() -> Webhook {
    Webhook::new(
        "event",
        "An event sent to a webhook endpoint.",
        "Autoxide POSTs each event an endpoint subscribed to, signed as Standard Webhooks. Answer any 2xx within \
         `AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS` (10 by default) to acknowledge it; any other answer, or none, is \
         retried with growing delays, 13 attempts over about two hours. The same event can arrive more than once: \
         process `data.id` once. An endpoint where no delivery succeeds for 5 days (the tenant setting `webhooks.pause_after_days`) after one failed for good is turned off. A test sent by hand \
         (`POST /api/v1/webhooks/{id}/test`) has `type` `webhooks.test`.",
    )
    .header("webhook-id", "The message id; the same on every retry of one delivery.")
    .header("webhook-timestamp", "When this attempt was signed, Unix seconds.")
    .header(
        "webhook-signature",
        "`v1,<base64 HMAC-SHA256>` of `webhook-id.webhook-timestamp.body` with the endpoint's secret (`whsec_…`). \
         After the secret was replaced with an overlap, two signatures separated by a space (new secret first): \
         accept the request when either matches.",
    )
    .optional_header(
        "Autoxide-Sandbox",
        "`true` when the event comes from a sandbox (test data, e.g. simulated payments); absent otherwise. Not signed: \
         the signed body's `sandbox` field says the same and is the one to trust.",
    )
}
