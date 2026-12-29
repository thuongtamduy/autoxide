//! Event module `webhooks` phát, cùng hình dạng `{"before": …, "after": …}` với mọi
//! module. Không bao giờ đặt secret của endpoint vào event.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

// `about_unit`: endpoint thuộc một nút (`org_id`; `null` là endpoint của cả khách), nên luật và webhook của một nhánh
// chỉ thấy event về endpoint của nhánh đó.
pub(crate) const ENDPOINT_CREATED: EventInfo =
    EventInfo::of::<EndpointCreated>("A webhook endpoint was created.").about_unit();
pub(crate) const ENDPOINT_UPDATED: EventInfo = EventInfo::of::<EndpointUpdated>(
    "A webhook endpoint's address, events or state changed, or its secret was replaced.",
)
.about_unit();
pub(crate) const ENDPOINT_DELETED: EventInfo =
    EventInfo::of::<EndpointDeleted>("A webhook endpoint was deleted.").about_unit();
pub(crate) const ENDPOINT_PAUSED: EventInfo = EventInfo::of::<EndpointPaused>(
    "The server turned a webhook endpoint off (`after.paused_reason`): every delivery to it failed for days, its \
     `http://` address is no longer allowed, or the person who answers for a unit's endpoint can no longer receive its events; a person with \
     `webhooks.manage` turns it on again.",
)
.about_unit();
pub(crate) const ENDPOINT_FAILING: EventInfo = EventInfo::of::<EndpointFailing>(
    "Deliveries to a webhook endpoint started to fail: 10 attempts in a row got no 2xx answer, or one delivery failed \
     for good. Recorded once, until a delivery succeeds or someone changes the endpoint. The server keeps retrying and \
     turns the endpoint off (`webhooks.endpoint_paused`) only when nothing succeeds for days.",
)
.about_unit();
pub(crate) const DELIVERY_REDELIVERED: EventInfo =
    EventInfo::of::<DeliveryRedelivered>("A webhook delivery was sent again by hand.").about_unit();
pub(crate) const DELIVERIES_RECOVERED: EventInfo = EventInfo::of::<DeliveriesRecovered>(
    "Failed webhook deliveries of one endpoint were queued again by hand (after an outage), or deliveries \
     skipped while it was turned off were replayed (`after.status`).",
)
.about_unit();

pub(crate) const TEST_SENT: EventInfo = EventInfo::of::<TestSent>(
    "A test event (`webhooks.test`) was sent by hand to one webhook endpoint.",
)
.about_unit();

/// A webhook endpoint, as events tell it (never its secret).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointSnapshot {
    /// The address's origin only (`scheme://host[:port]`), without path, query or credentials.
    pub url: String,
    pub description: String,
    /// The event names it receives (`*`: every event).
    pub events: Vec<String>,
    pub disabled: bool,
    /// The unit whose events it receives; `null`: every unit (an endpoint of the whole tenant).
    pub org_id: Option<Uuid>,
    /// Why the server turned it off (`delivery_failing`, `owner_unavailable`, `permission_lost`,
    /// `credential_revoked`, `insecure_url`, `endpoint_gone`, `creator_outside_tenant`); absent when a person did, or while it is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,
    /// Names of the extra headers sent with each request (never their values); absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub header_names: Vec<String>,
    /// `true` in `after` when the change replaced the extra headers (their values are never shown, so a change of
    /// values alone would otherwise look like no change); absent otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub headers_replaced: bool,
}

/// What changed on a webhook endpoint: the endpoint itself, or only its secret.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum EndpointChange {
    /// The endpoint's address, events or state.
    Endpoint(EndpointSnapshot),
    /// The secret was replaced (in `after` only).
    Secret(SecretReplaced),
}

/// The endpoint's secret was replaced; the secret itself is never in an event.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SecretReplaced {
    /// Always `true`.
    pub secret_replaced: bool,
    /// Until when the previous secret still signs each delivery too (UTC); absent when it stopped at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_valid_until: Option<autoxide_kernel::time::Timestamp>,
    /// The endpoint's unit; `null`: an endpoint of the whole tenant.
    pub org_id: Option<Uuid>,
}

/// A webhook delivery, as `webhooks.delivery_redelivered` tells it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeliverySnapshot {
    pub delivery_id: Uuid,
    /// The delivery's status (`pending` after it was sent again).
    pub status: String,
    /// The event the delivery carries (in `after` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_name: Option<String>,
    /// The unit of the delivery's endpoint; `null`: an endpoint of the whole tenant.
    pub org_id: Option<Uuid>,
}

/// Failed or skipped deliveries of one endpoint queued again, as `webhooks.deliveries_recovered` tells it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Recovery {
    pub endpoint_id: Uuid,
    /// Which deliveries were queued again: `failed` (`recover`) or `skipped` (`replay-skipped`).
    pub status: String,
    /// Deliveries created from this moment on were queued again (UTC).
    pub since: autoxide_kernel::time::Timestamp,
    /// How many deliveries were queued again by this call.
    pub queued: u32,
    /// The endpoint's unit; `null`: an endpoint of the whole tenant.
    pub org_id: Option<Uuid>,
}

/// A test event queued for one endpoint, as `webhooks.test_sent` tells it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TestDelivery {
    pub endpoint_id: Uuid,
    /// The delivery that carries the test event; follow it with `GET /api/v1/webhooks/deliveries/{id}`.
    pub delivery_id: Uuid,
    /// The endpoint's unit; `null`: an endpoint of the whole tenant.
    pub org_id: Option<Uuid>,
}

/// Payload of `webhooks.test_sent`: `after` tells which endpoint got the test and its delivery.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TestSent(pub Change<TestDelivery>);

impl Event for TestSent {
    const NAME: &'static str = "webhooks.test_sent";
}

/// Payload of `webhooks.endpoint_created`: `after` is the new endpoint.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointCreated(pub Change<EndpointSnapshot>);

/// Payload of `webhooks.endpoint_updated`: the endpoint before and after, or `after.secret_replaced` alone.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointUpdated(pub Change<EndpointChange>);

/// Payload of `webhooks.endpoint_deleted`: `before` is the deleted endpoint.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointDeleted(pub Change<EndpointSnapshot>);

/// A webhook endpoint whose deliveries fail, as `webhooks.endpoint_failing` tells it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FailingEndpoint {
    pub endpoint_id: Uuid,
    /// The address's origin only (`scheme://host[:port]`), without path, query or credentials.
    pub url: String,
    /// Attempts in a row (of every delivery to it) that got no 2xx answer; `0` when the server refused to send (an
    /// address inside a private network).
    pub failures: i32,
    /// The endpoint's unit; `null`: an endpoint of the whole tenant.
    pub org_id: Option<Uuid>,
}

/// Payload of `webhooks.endpoint_failing`: `after` tells which endpoint fails.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointFailing(pub Change<FailingEndpoint>);

impl Event for EndpointFailing {
    const NAME: &'static str = "webhooks.endpoint_failing";
}

/// Payload of `webhooks.endpoint_paused`: the endpoint before and after the server turned it off.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointPaused(pub Change<EndpointSnapshot>);

/// Payload of `webhooks.delivery_redelivered`: the delivery before and after it was queued again.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeliveryRedelivered(pub Change<DeliverySnapshot>);

/// Payload of `webhooks.deliveries_recovered`: `after` tells which deliveries were queued again.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeliveriesRecovered(pub Change<Recovery>);

impl Event for DeliveriesRecovered {
    const NAME: &'static str = "webhooks.deliveries_recovered";
}

impl Event for EndpointCreated {
    const NAME: &'static str = "webhooks.endpoint_created";
}

impl Event for EndpointUpdated {
    const NAME: &'static str = "webhooks.endpoint_updated";
}

impl Event for EndpointDeleted {
    const NAME: &'static str = "webhooks.endpoint_deleted";
}

impl Event for EndpointPaused {
    const NAME: &'static str = "webhooks.endpoint_paused";
}

impl Event for DeliveryRedelivered {
    const NAME: &'static str = "webhooks.delivery_redelivered";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        ENDPOINT_CREATED,
        ENDPOINT_UPDATED,
        ENDPOINT_DELETED,
        ENDPOINT_FAILING,
        ENDPOINT_PAUSED,
        DELIVERY_REDELIVERED,
        DELIVERIES_RECOVERED,
        TEST_SENT,
    ]
}

/// Chủ thể (subject) của event về endpoint `id`.
pub(crate) fn endpoint_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("webhooks.endpoint:{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // JSON trên dây của từng payload (có `org_id`, kể cả `null`: event `about_unit`).
    #[test]
    fn json_tren_day_khong_doi() {
        let endpoint = || EndpointSnapshot {
            url: "https://example.com".into(),
            description: "CRM".into(),
            events: vec!["*".into()],
            disabled: false,
            org_id: None,
            paused_reason: None,
            header_names: Vec::new(),
            headers_replaced: false,
        };
        let old = json!({"url": "https://example.com", "description": "CRM", "events": ["*"], "disabled": false, "org_id": null});
        let created = EndpointCreated(Change::created(endpoint()));
        assert_eq!(serde_json::to_value(&created).unwrap(), json!({"after": old}));
        let updated = EndpointUpdated(Change::updated(
            EndpointChange::Endpoint(endpoint()),
            EndpointChange::Endpoint(endpoint()),
        ));
        assert_eq!(serde_json::to_value(&updated).unwrap(), json!({"before": old, "after": old}));
        let secret = EndpointUpdated(Change::new(
            None,
            Some(EndpointChange::Secret(SecretReplaced {
                secret_replaced: true,
                previous_valid_until: None,
                org_id: None,
            })),
        ));
        assert_eq!(
            serde_json::to_value(&secret).unwrap(),
            json!({"after": {"secret_replaced": true, "org_id": null}})
        );
        let id = Uuid::now_v7();
        let redelivered = DeliveryRedelivered(Change::updated(
            DeliverySnapshot {
                delivery_id: id,
                status: "failed".into(),
                event_name: None,
                org_id: None,
            },
            DeliverySnapshot {
                delivery_id: id,
                status: "pending".into(),
                event_name: Some("auth.user_created".into()),
                org_id: None,
            },
        ));
        assert_eq!(
            serde_json::to_value(&redelivered).unwrap(),
            json!({
                "before": {"delivery_id": id, "status": "failed", "org_id": null},
                "after": {"delivery_id": id, "status": "pending", "event_name": "auth.user_created", "org_id": null},
            })
        );
    }

    #[test]
    fn moi_event_co_schema_payload() {
        assert!(all().iter().all(|event| event.payload_schema().is_some()));
    }
}
