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
    "The server turned a unit's webhook endpoint off because the person who answers for it can no longer \
     receive its events (`after.paused_reason`); a person with `webhooks.manage` turns it on again.",
)
.about_unit();
pub(crate) const DELIVERY_REDELIVERED: EventInfo =
    EventInfo::of::<DeliveryRedelivered>("A webhook delivery was sent again by hand.").about_unit();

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
    /// Why the server turned it off (`owner_unavailable`, `permission_lost`, `credential_revoked`,
    /// `review_after_upgrade`); absent when a person did, or while it is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,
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

/// Payload of `webhooks.endpoint_created`: `after` is the new endpoint.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointCreated(pub Change<EndpointSnapshot>);

/// Payload of `webhooks.endpoint_updated`: the endpoint before and after, or `after.secret_replaced` alone.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointUpdated(pub Change<EndpointChange>);

/// Payload of `webhooks.endpoint_deleted`: `before` is the deleted endpoint.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointDeleted(pub Change<EndpointSnapshot>);

/// Payload of `webhooks.endpoint_paused`: the endpoint before and after the server turned it off.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndpointPaused(pub Change<EndpointSnapshot>);

/// Payload of `webhooks.delivery_redelivered`: the delivery before and after it was queued again.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeliveryRedelivered(pub Change<DeliverySnapshot>);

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
        ENDPOINT_PAUSED,
        DELIVERY_REDELIVERED,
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
            Some(EndpointChange::Secret(SecretReplaced { secret_replaced: true, org_id: None })),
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
