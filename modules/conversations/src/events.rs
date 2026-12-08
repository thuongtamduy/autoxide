//! Event module `conversations` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module (audit
//! đọc "trước / sau" từ đó), cộng trường `audience`: người mua và nhân viên được giao của cuộc trò
//! chuyện — stream SSE của kernel đưa event tới họ dù họ không có `conversations.read` ở cả khách.
//! Event KHÔNG mang nội dung tin nhắn, email hay số điện thoại.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::permissions::{CALL, MANAGE, READ};

pub(crate) const THREAD_OPENED: EventInfo =
    EventInfo::of::<ThreadOpened>("A customer started a conversation with a unit.")
        .about_unit()
        .streamable(READ.permission())
        .to_audience();
pub(crate) const THREAD_UPDATED: EventInfo = EventInfo::of::<ThreadUpdated>(
    "A conversation was read, handed to a person, given an AI draft or handed over as a ticket.",
)
.about_unit()
.streamable(READ.permission())
.to_audience();
pub(crate) const THREAD_ASSIGNED: EventInfo =
    EventInfo::of::<ThreadAssigned>("A conversation got a new assignee.")
        .about_unit()
        .streamable(READ.permission())
        .to_audience();
pub(crate) const THREAD_CLOSED: EventInfo =
    EventInfo::of::<ThreadClosed>("A conversation was closed.")
        .about_unit()
        .streamable(READ.permission())
        .to_audience();
pub(crate) const MESSAGE_CREATED: EventInfo = EventInfo::of::<MessageCreated>(
    "A message was added to a conversation (without its text: read it over REST).",
)
.about_unit()
.streamable(READ.permission())
.to_audience();
pub(crate) const MESSAGE_RECALLED: EventInfo = EventInfo::of::<MessageRecalled>(
    "The author of a message recalled it within the allowed time.",
)
.about_unit()
.streamable(READ.permission())
.to_audience();
pub(crate) const TYPING: EventInfo = EventInfo::of::<Typing>(
    "Someone is typing in a conversation (only for real-time display; never stored elsewhere).",
)
.about_unit()
.streamable(READ.permission())
.to_audience();
pub(crate) const CUSTOMER_BLOCKED: EventInfo = EventInfo::of::<CustomerBlocked>(
    "A unit blocked a customer from writing, or lifted the block.",
)
.about_unit();
pub(crate) const REPORT_CREATED: EventInfo =
    EventInfo::of::<ReportCreated>("Someone reported a conversation or a message as abusive.")
        .about_unit()
        .streamable(MANAGE.permission());
pub(crate) const REPORT_RESOLVED: EventInfo =
    EventInfo::of::<ReportResolved>("A report of abuse was reviewed.").about_unit();

pub(crate) const CALLBACK_REQUESTED: EventInfo = EventInfo::of::<CallbackRequested>(
    "A customer asked the shop to call them back (without the phone number).",
)
.about_unit()
.streamable(CALL.permission())
.to_audience();
pub(crate) const CALL_UPDATED: EventInfo = EventInfo::of::<CallUpdated>(
    "A call of a conversation changed status (without phone numbers).",
)
.about_unit()
.streamable(CALL.permission())
.to_audience();
pub(crate) const CALL_ENDED: EventInfo = EventInfo::of::<CallEnded>(
    "A call ended: direction, outcome, duration and whether it was recorded.",
)
.about_unit();
pub(crate) const RECORDING_OPENED: EventInfo =
    EventInfo::of::<RecordingOpened>("Someone listened to a call recording.").about_unit();
pub(crate) const RECORDING_DELETED: EventInfo = EventInfo::of::<RecordingDeleted>(
    "A call recording was deleted (on request, at the end of its retention or with the account).",
)
.about_unit();
pub(crate) const VOICE_LINE_CHANGED: EventInfo = EventInfo::of::<VoiceLineChanged>(
    "The phone line of a unit was set up or changed (recording on or off).",
)
.about_unit();

/// The payload of every event of the module: the record before and after the change, plus the
/// people who get the event through the stream although they lack the permission.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Changed<T> {
    /// The record before the change; absent when it was created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<T>,
    /// The record after the change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<T>,
    /// People who receive the event through the stream although they have no permission at tenant
    /// level (the customer and the assignee of the conversation); removed from what clients get.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audience: Vec<Uuid>,
}

impl<T> Changed<T> {
    /// A record that came into being.
    pub(crate) fn created(after: T, audience: Vec<Uuid>) -> Self {
        Changed { before: None, after: Some(after), audience }
    }

    /// A record that changed.
    pub(crate) fn updated(before: T, after: T, audience: Vec<Uuid>) -> Self {
        Changed { before: Some(before), after: Some(after), audience }
    }
}

macro_rules! event {
    ($kind:ident, $snapshot:ident, $name:literal) => {
        /// Payload of this event.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Changed<$snapshot>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// A conversation, as events tell it. No message text, email or phone number.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ThreadSnapshot {
    /// The conversation.
    pub id: Uuid,
    /// The organization unit the customer wrote to.
    pub org_id: Uuid,
    /// The customer's account.
    pub customer_user_id: Option<Uuid>,
    /// The subject, if the customer gave one.
    pub subject: Option<String>,
    /// `open` or `closed`.
    pub status: String,
    /// The staff member the conversation is assigned to.
    pub assignee_user_id: Option<Uuid>,
    /// Messages the customer has not read.
    pub unread_customer: i32,
    /// Messages the staff has not read.
    pub unread_staff: i32,
    /// Whether the conversation waits for a person.
    pub needs_agent: bool,
    /// Whether automatic answers are paused.
    pub auto_reply_paused: bool,
    /// The ticket the conversation was handed over as, if any.
    pub ticket_id: Option<Uuid>,
}

/// A message, as events tell it. Never carries the text.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MessageSnapshot {
    /// The message.
    pub id: Uuid,
    /// The organization unit of the conversation.
    pub org_id: Uuid,
    /// The conversation.
    pub thread_id: Uuid,
    /// `customer`, `agent` or `system`.
    pub author_kind: String,
    /// The author's account; `null` for the system.
    pub author_user_id: Option<Uuid>,
    /// Whether it was sent automatically.
    pub auto_reply: bool,
    /// The call the message reports, if any.
    pub call_id: Option<Uuid>,
}

/// Someone typing.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TypingSnapshot {
    /// The conversation.
    pub thread_id: Uuid,
    /// The organization unit of the conversation.
    pub org_id: Uuid,
    /// `agent` or `customer`.
    pub author_kind: String,
    /// Who is typing.
    pub user_id: Uuid,
}

/// A customer blocked or unblocked by a unit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BlockSnapshot {
    /// The organization unit.
    pub org_id: Uuid,
    /// The customer.
    pub user_id: Uuid,
    /// `true` when the customer was blocked, `false` when the block was lifted.
    pub blocked: bool,
}

/// A report of abuse, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReportSnapshot {
    /// The report.
    pub id: Uuid,
    /// The organization unit of the conversation.
    pub org_id: Uuid,
    /// The reported conversation.
    pub thread_id: Uuid,
    /// The reported message; `null` when the whole conversation was reported.
    pub message_id: Option<Uuid>,
    /// Who reported (`customer` or `staff`).
    pub reporter_kind: String,
    /// `open` or `resolved`.
    pub status: String,
}

/// A call-back request, as events tell it. No phone number.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CallbackSnapshot {
    /// The request.
    pub id: Uuid,
    /// The organization unit.
    pub org_id: Uuid,
    /// The conversation.
    pub thread_id: Uuid,
    /// The status of the request.
    pub status: String,
    /// Start of the window the customer can be called in.
    pub window_start: Timestamp,
    /// End of that window.
    pub window_end: Timestamp,
    /// How many times the customer was called.
    pub attempts: i32,
}

/// A call, as events tell it. No phone number, no recording key.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CallSnapshot {
    /// The call.
    pub id: Uuid,
    /// The conversation.
    pub thread_id: Uuid,
    /// The organization unit.
    pub org_id: Uuid,
    /// The call-back request it answers; `null` when there is none.
    pub callback_id: Option<Uuid>,
    /// `inbound` or `outbound`.
    pub direction: String,
    /// The status of the call.
    pub status: String,
    /// The staff member on the call.
    pub agent_user_id: Option<Uuid>,
    /// How long the call lasted; `null` until it ended.
    pub duration_seconds: Option<i32>,
    /// Whether recording is on for the line.
    pub recording_enabled: bool,
    /// Whether a recording exists.
    pub recorded: bool,
}

/// A call recording that someone opened.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RecordingSnapshot {
    /// The call.
    pub call_id: Uuid,
    /// The organization unit.
    pub org_id: Uuid,
    /// The conversation.
    pub thread_id: Uuid,
}

/// A call recording that was deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RecordingDeletedSnapshot {
    /// The call.
    pub call_id: Uuid,
    /// The organization unit.
    pub org_id: Uuid,
    /// The conversation.
    pub thread_id: Uuid,
    /// Why it was deleted (`request`, `retention` or `account_deleted`).
    pub reason: String,
}

/// The phone line of a unit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VoiceLineSnapshot {
    /// The organization unit.
    pub org_id: Uuid,
    /// The telephony provider.
    pub provider: String,
    /// Whether calls are recorded.
    pub recording_enabled: bool,
    /// Whether the line is in use.
    pub active: bool,
}

event!(ThreadOpened, ThreadSnapshot, "conversations.thread_opened");
event!(ThreadUpdated, ThreadSnapshot, "conversations.thread_updated");
event!(ThreadAssigned, ThreadSnapshot, "conversations.thread_assigned");
event!(ThreadClosed, ThreadSnapshot, "conversations.thread_closed");
event!(MessageCreated, MessageSnapshot, "conversations.message_created");
event!(MessageRecalled, MessageSnapshot, "conversations.message_recalled");
event!(Typing, TypingSnapshot, "conversations.typing");
event!(CustomerBlocked, BlockSnapshot, "conversations.customer_blocked");
event!(ReportCreated, ReportSnapshot, "conversations.report_created");
event!(ReportResolved, ReportSnapshot, "conversations.report_resolved");
event!(CallbackRequested, CallbackSnapshot, "conversations.callback_requested");
event!(CallUpdated, CallSnapshot, "conversations.call_updated");
event!(CallEnded, CallSnapshot, "conversations.call_ended");
event!(RecordingOpened, RecordingSnapshot, "conversations.recording_opened");
event!(RecordingDeleted, RecordingDeletedSnapshot, "conversations.recording_deleted");
event!(VoiceLineChanged, VoiceLineSnapshot, "conversations.voice_line_changed");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        THREAD_OPENED,
        THREAD_UPDATED,
        THREAD_ASSIGNED,
        THREAD_CLOSED,
        MESSAGE_CREATED,
        MESSAGE_RECALLED,
        TYPING,
        CUSTOMER_BLOCKED,
        REPORT_CREATED,
        REPORT_RESOLVED,
        CALLBACK_REQUESTED,
        CALL_UPDATED,
        CALL_ENDED,
        RECORDING_OPENED,
        RECORDING_DELETED,
        VOICE_LINE_CHANGED,
    ]
}

/// Chủ thể (subject) của event về cuộc trò chuyện `id`.
pub(crate) fn thread_subject(id: Uuid) -> Option<String> {
    Some(format!("conversations.thread:{id}"))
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
        let (thread, org, user, staff) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let snapshot = |status: &str| ThreadSnapshot {
            id: thread,
            org_id: org,
            customer_user_id: Some(user),
            subject: None,
            status: status.to_owned(),
            assignee_user_id: None,
            unread_customer: 0,
            unread_staff: 2,
            needs_agent: true,
            auto_reply_paused: false,
            ticket_id: None,
        };
        let snapshot_json = |status: &str| {
            json!({"id": thread, "org_id": org, "customer_user_id": user, "subject": null,
                "status": status, "assignee_user_id": null, "unread_customer": 0,
                "unread_staff": 2, "needs_agent": true, "auto_reply_paused": false,
                "ticket_id": null})
        };
        // `audience` có khi có người nhận, vắng khi rỗng; `before` vắng khi tạo.
        let opened = ThreadOpened(Changed::created(snapshot("open"), vec![user]));
        assert_eq!(value(&opened), json!({"after": snapshot_json("open"), "audience": [user]}));
        let closed =
            ThreadClosed(Changed::updated(snapshot("open"), snapshot("closed"), vec![user, staff]));
        assert_eq!(
            value(&closed),
            json!({"before": snapshot_json("open"), "after": snapshot_json("closed"),
                "audience": [user, staff]})
        );
        let message = MessageSnapshot {
            id: thread,
            org_id: org,
            thread_id: thread,
            author_kind: "customer".to_owned(),
            author_user_id: Some(user),
            auto_reply: false,
            call_id: None,
        };
        assert_eq!(
            value(&MessageCreated(Changed::created(message, Vec::new()))),
            json!({"after": {"id": thread, "org_id": org, "thread_id": thread,
                "author_kind": "customer", "author_user_id": user, "auto_reply": false,
                "call_id": null}})
        );
        let typing = TypingSnapshot {
            thread_id: thread,
            org_id: org,
            author_kind: "agent".to_owned(),
            user_id: staff,
        };
        assert_eq!(
            value(&Typing(Changed::created(typing, vec![user]))),
            json!({"after": {"thread_id": thread, "org_id": org, "author_kind": "agent",
                "user_id": staff}, "audience": [user]})
        );
        let call = CallSnapshot {
            id: thread,
            thread_id: thread,
            org_id: org,
            callback_id: None,
            direction: "inbound".to_owned(),
            status: "completed".to_owned(),
            agent_user_id: Some(staff),
            duration_seconds: Some(61),
            recording_enabled: true,
            recorded: false,
        };
        assert_eq!(
            value(&CallEnded(Changed::created(call, Vec::new()))),
            json!({"after": {"id": thread, "thread_id": thread, "org_id": org, "callback_id": null,
                "direction": "inbound", "status": "completed", "agent_user_id": staff,
                "duration_seconds": 61, "recording_enabled": true, "recorded": false}})
        );
        let deleted = RecordingDeletedSnapshot {
            call_id: thread,
            org_id: org,
            thread_id: thread,
            reason: "retention".to_owned(),
        };
        assert_eq!(
            value(&RecordingDeleted(Changed::created(deleted, Vec::new()))),
            json!({"after": {"call_id": thread, "org_id": org, "thread_id": thread,
                "reason": "retention"}})
        );
        let blocked = BlockSnapshot { org_id: org, user_id: user, blocked: true };
        assert_eq!(
            value(&CustomerBlocked(Changed::created(blocked, Vec::new()))),
            json!({"after": {"org_id": org, "user_id": user, "blocked": true}})
        );
    }
}
