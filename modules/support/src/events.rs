//! Event module `support` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module (audit
//! đọc "trước / sau" từ đó). Event KHÔNG mang email, số điện thoại, token hay nội dung tin nhắn —
//! chỉ ID, trạng thái, loại, tác giả.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const TICKET_CREATED: EventInfo =
    EventInfo::of::<TicketCreated>("A support ticket was opened.").about_unit();
pub(crate) const TICKET_STATUS_CHANGED: EventInfo = EventInfo::of::<TicketStatusChanged>(
    "A support ticket changed status (open, pending, solved, closed).",
)
.about_unit();
pub(crate) const TICKET_UPDATED: EventInfo = EventInfo::of::<TicketUpdated>(
    "The priority, category or assignee of a support ticket changed.",
)
.about_unit();
pub(crate) const TICKET_ASSIGNED: EventInfo =
    EventInfo::of::<TicketAssigned>("A support ticket got a new assignee or team.").about_unit();
pub(crate) const MESSAGE_ADDED: EventInfo = EventInfo::of::<MessageAdded>(
    "A message, internal note or system line was added to a support ticket (without its text).",
)
.about_unit();
pub(crate) const MESSAGE_HIDDEN: EventInfo =
    EventInfo::of::<MessageHidden>("A message of a support ticket was hidden.").about_unit();
pub(crate) const SETTINGS_CHANGED: EventInfo =
    EventInfo::of::<SettingsChanged>("Support teams, team members or routing rules changed.")
        .about_unit();
pub(crate) const TICKET_BREACHED: EventInfo = EventInfo::of::<TicketBreached>(
    "A support ticket missed its first-response or resolution deadline.",
)
.about_unit();
pub(crate) const TICKET_LINKED: EventInfo =
    EventInfo::of::<TicketLinked>("A record was linked to or unlinked from a support ticket.")
        .about_unit();
pub(crate) const TICKET_ESCALATED: EventInfo = EventInfo::of::<TicketEscalated>(
    "A support ticket was handed over as a consumer complaint or to the platform.",
)
.about_unit();
pub(crate) const SATISFACTION_RECORDED: EventInfo =
    EventInfo::of::<SatisfactionRecorded>("A customer rated the support of a ticket.").about_unit();
pub(crate) const AUTO_REPLIED: EventInfo = EventInfo::of::<AutoReplied>(
    "An approved answer or an answer from exact data was sent automatically (without its text).",
)
.about_unit();
pub(crate) const AUTO_REPLY_DISABLED: EventInfo = EventInfo::of::<AutoReplyDisabled>(
    "A saved reply stopped being used for automatic answers (reported wrong too often).",
)
.about_unit();
pub(crate) const TICKETS_CLAIMED: EventInfo = EventInfo::of::<TicketsClaimed>(
    "Guest tickets were attached to the account that verified the same email or phone number.",
)
.about_tenant();

/// Một loại event: tên + `Change<Snapshot>`.
macro_rules! event {
    ($kind:ident, $snapshot:ident, $name:literal) => {
        /// Payload of this event: the record before and after the change.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<$snapshot>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// A support ticket, as events tell it. No email, phone number or token.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TicketSnapshot {
    /// The public ticket number.
    pub number: String,
    /// The organization unit the ticket belongs to.
    pub org_id: Uuid,
    /// `open`, `pending`, `solved` or `closed`.
    pub status: String,
    /// How the ticket was resolved; `null` while it is not.
    pub resolution: Option<String>,
    /// The priority of the ticket.
    pub priority: String,
    /// The category of the ticket.
    pub category: String,
    /// The channel the ticket came in through.
    pub channel: String,
    /// The staff member the ticket is assigned to.
    pub assignee_user_id: Option<Uuid>,
    /// The team the ticket is assigned to.
    pub team_id: Option<Uuid>,
    /// The buyer who asked; `null` for a guest.
    pub requester_user_id: Option<Uuid>,
}

/// A message of a ticket, as events tell it. Never carries the text.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MessageSnapshot {
    /// The message.
    pub id: Uuid,
    /// The ticket it belongs to.
    pub ticket_id: Uuid,
    /// The organization unit of the ticket.
    pub org_id: Uuid,
    /// `public`, `internal` or `system`.
    pub kind: String,
    /// `customer`, `agent` or `system`.
    pub author_kind: String,
    /// The author's account; `null` for a guest or the system.
    pub author_user_id: Option<Uuid>,
    /// The staff members mentioned; stated only by `support.message_added` of a message written
    /// through the API.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mentions: Option<Vec<Uuid>>,
    /// Why the message was hidden; stated only by `support.message_hidden`, after the change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden_reason: Option<String>,
}

/// A record linked to or unlinked from a ticket.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TicketLinkSnapshot {
    /// The ticket.
    pub ticket_id: Uuid,
    /// The organization unit of the ticket.
    pub org_id: Uuid,
    /// The linked record, as `<module>.<kind>:<id>`.
    pub target: String,
}

/// A rating a customer gave.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SatisfactionSnapshot {
    /// The ticket.
    pub ticket_id: Uuid,
    /// The organization unit of the ticket.
    pub org_id: Uuid,
    /// The rating, 1 to 5.
    pub satisfaction: i16,
}

/// An automatic answer that was sent.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AutoReplySnapshot {
    /// The ticket.
    pub ticket_id: Uuid,
    /// The organization unit of the ticket.
    pub org_id: Uuid,
    /// `macro` (an approved saved reply) or `fact` (an answer from exact data).
    pub source: String,
    /// The saved reply used; `null` for an answer from data.
    pub macro_id: Option<Uuid>,
}

/// A saved reply that stopped being used for automatic answers.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AutoReplyDisabledSnapshot {
    /// The saved reply.
    pub macro_id: Uuid,
    /// The organization unit of the saved reply.
    pub org_id: Uuid,
    /// Always `reported_wrong`.
    pub reason: String,
}

/// Guest tickets attached to an account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TicketsClaimedSnapshot {
    /// The account that verified the email or phone number.
    pub user_id: Uuid,
    /// The tickets that were attached.
    pub ticket_ids: Vec<Uuid>,
}

/// What a settings change was about. Exactly the fields that apply to the change are stated.
#[derive(Debug, Default, Serialize, Schema)]
pub(crate) struct SettingsDetails {
    /// A team that was created, changed or deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<Uuid>,
    /// The name of the team.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `true` when the team, rule or saved reply was deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<bool>,
    /// A team member that was added or changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<Uuid>,
    /// Whether that member accepts new tickets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepting: Option<bool>,
    /// A team member that was removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<Uuid>,
    /// A routing rule that was created or deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<Uuid>,
    /// A saved reply that was created, changed or deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_reply: Option<Uuid>,
    /// Whether the saved reply is used for automatic answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_reply: Option<bool>,
    /// The organization unit whose support policy was set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<Uuid>,
    /// `true` when the policy was reset to the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset: Option<bool>,
}

/// A settings change of one organization unit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SettingsSnapshot {
    /// The organization unit whose settings changed.
    pub org_id: Uuid,
    /// What the change was about.
    #[serde(flatten)]
    pub details: SettingsDetails,
}

event!(TicketCreated, TicketSnapshot, "support.ticket_created");
event!(TicketStatusChanged, TicketSnapshot, "support.ticket_status_changed");
event!(TicketUpdated, TicketSnapshot, "support.ticket_updated");
event!(TicketAssigned, TicketSnapshot, "support.ticket_assigned");
event!(MessageAdded, MessageSnapshot, "support.message_added");
event!(MessageHidden, MessageSnapshot, "support.message_hidden");
event!(TicketsClaimed, TicketsClaimedSnapshot, "support.tickets_claimed");
event!(AutoReplied, AutoReplySnapshot, "support.auto_replied");
event!(AutoReplyDisabled, AutoReplyDisabledSnapshot, "support.auto_reply_disabled");
event!(TicketLinked, TicketLinkSnapshot, "support.ticket_linked");
event!(TicketEscalated, TicketSnapshot, "support.ticket_escalated");
event!(SatisfactionRecorded, SatisfactionSnapshot, "support.satisfaction_recorded");
event!(TicketBreached, TicketSnapshot, "support.ticket_breached");
event!(SettingsChanged, SettingsSnapshot, "support.settings_changed");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        TICKET_CREATED,
        TICKET_STATUS_CHANGED,
        TICKET_UPDATED,
        TICKET_ASSIGNED,
        MESSAGE_ADDED,
        MESSAGE_HIDDEN,
        TICKETS_CLAIMED,
        AUTO_REPLIED,
        AUTO_REPLY_DISABLED,
        TICKET_LINKED,
        TICKET_ESCALATED,
        SATISFACTION_RECORDED,
        TICKET_BREACHED,
        SETTINGS_CHANGED,
    ]
}

/// Chủ thể (subject) của event về phiếu `id`.
pub(crate) fn ticket_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("support.ticket:{id}"))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn value<T: Serialize>(payload: &T) -> Value {
        serde_json::to_value(payload).unwrap()
    }

    #[test]
    fn moi_event_co_schema_payload() {
        for event in all() {
            assert!(event.payload_schema().is_some(), "{} has no payload schema", event.name());
        }
    }

    /// Payload có kiểu phải cho ra đúng JSON như khi còn dựng bằng `json!` (hợp đồng với module khác).
    #[test]
    fn payload_giu_nguyen_json() {
        let (ticket, org, user, team, message) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let snapshot = TicketSnapshot {
            number: "T-1".to_owned(),
            org_id: org,
            status: "open".to_owned(),
            resolution: None,
            priority: "normal".to_owned(),
            category: "general".to_owned(),
            channel: "web".to_owned(),
            assignee_user_id: None,
            team_id: Some(team),
            requester_user_id: None,
        };
        let snapshot_json = json!({"number": "T-1", "org_id": org, "status": "open", "resolution": null,
            "priority": "normal", "category": "general", "channel": "web",
            "assignee_user_id": null, "team_id": team, "requester_user_id": null});
        assert_eq!(value(&snapshot), snapshot_json);
        // `before` có khi cập nhật, vắng khi tạo.
        assert_eq!(
            value(&TicketCreated(Change::created(snapshot))),
            json!({"after": snapshot_json})
        );
        // Tin nhắn: `mentions` và `hidden_reason` chỉ có khi event nêu.
        let plain = MessageSnapshot {
            id: message,
            ticket_id: ticket,
            org_id: org,
            kind: "public".to_owned(),
            author_kind: "customer".to_owned(),
            author_user_id: Some(user),
            mentions: None,
            hidden_reason: None,
        };
        let base = json!({"id": message, "ticket_id": ticket, "org_id": org, "kind": "public",
            "author_kind": "customer", "author_user_id": user});
        assert_eq!(value(&plain), base);
        let full = MessageSnapshot {
            mentions: Some(vec![user]),
            hidden_reason: Some("spam".to_owned()),
            ..plain
        };
        let mut full_json = base;
        full_json["mentions"] = json!([user]);
        full_json["hidden_reason"] = json!("spam");
        assert_eq!(value(&full), full_json);
        // Cài đặt: chỉ trường áp dụng, `org_id` luôn có.
        let settings = SettingsSnapshot {
            org_id: org,
            details: SettingsDetails {
                team: Some(team),
                member: Some(user),
                accepting: Some(true),
                ..Default::default()
            },
        };
        assert_eq!(
            value(&SettingsChanged(Change::created(settings))),
            json!({"after": {"org_id": org, "team": team, "member": user, "accepting": true}})
        );
        let link = TicketLinkSnapshot {
            ticket_id: ticket,
            org_id: org,
            target: "orders.order:1".to_owned(),
        };
        assert_eq!(
            value(&TicketLinked(Change::deleted(link))),
            json!({"before": {"ticket_id": ticket, "org_id": org, "target": "orders.order:1"}})
        );
        let replied = AutoReplySnapshot {
            ticket_id: ticket,
            org_id: org,
            source: "fact".to_owned(),
            macro_id: None,
        };
        assert_eq!(
            value(&replied),
            json!({"ticket_id": ticket, "org_id": org, "source": "fact", "macro_id": null})
        );
        let claimed = TicketsClaimedSnapshot { user_id: user, ticket_ids: vec![ticket] };
        assert_eq!(value(&claimed), json!({"user_id": user, "ticket_ids": [ticket]}));
        let rated = SatisfactionSnapshot { ticket_id: ticket, org_id: org, satisfaction: 5 };
        assert_eq!(value(&rated), json!({"ticket_id": ticket, "org_id": org, "satisfaction": 5}));
        let disabled = AutoReplyDisabledSnapshot {
            macro_id: message,
            org_id: org,
            reason: "reported_wrong".to_owned(),
        };
        assert_eq!(
            value(&disabled),
            json!({"macro_id": message, "org_id": org, "reason": "reported_wrong"})
        );
    }
}
