//! Event module `notes` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module:
//! module `audit` ghi "trước / sau" từ đó. Event ghi CÙNG transaction với thay đổi.
//!
//! Payload chỉ mang `id` + `org_id`, KHÔNG mang tiêu đề hay thân ghi chú: event đi vào outbox, audit log và webhook
//! (ra khỏi server), nên nội dung do người dùng gõ ở lại trong bảng của module, bên nhận đọc qua REST / service khi cần.
//! Vì payload không có dữ liệu cá nhân nên event không khai `.personal(…)`; module có payload mang email, tên…
//! thì khai `.personal(<module>.read_personal)` như `auth`.
//!
//! Mỗi event có kiểu payload riêng (`EventInfo::of`): schema của nó là hợp đồng với bên nhận (`docs/events.json`).

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

// Câu "hoạt động gần đây" (`GET /api/v1/audit/activity`): chỉ người đọc được ghi chú (cùng phạm vi `notes.read`) thấy.
pub(crate) const NOTE_CREATED: EventInfo = EventInfo::of::<NoteCreated>("A note was created.")
    .about_unit()
    .activity("{actor} created a note", crate::permissions::NOTES_READ.permission());
pub(crate) const NOTE_UPDATED: EventInfo =
    EventInfo::of::<NoteUpdated>("A note's title or body changed.").about_unit();
pub(crate) const NOTE_DELETED: EventInfo =
    EventInfo::of::<NoteDeleted>("A note was moved to the trash.").about_unit();
pub(crate) const NOTE_RESTORED: EventInfo =
    EventInfo::of::<NoteRestored>("A note was restored from the trash.").about_unit();
pub(crate) const NOTE_PURGED: EventInfo =
    EventInfo::of::<NotePurged>("A note in the trash was deleted for good.").about_unit();

/// A note, as events tell it: only what receivers need to find the note again.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct NoteRef {
    /// The note's id.
    pub id: Uuid,
    /// The organization unit that owns the note; absent when it belongs to none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<Uuid>,
}

/// Một loại event: tên + payload `Change<NoteRef>` (kiểu `Change` của kernel; schema vào `docs/events.json`).
macro_rules! event {
    ($kind:ident, $name:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<NoteRef>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(
    NoteCreated,
    "notes.note_created",
    "Payload of `notes.note_created`: `after` is the new note."
);
event!(
    NoteUpdated,
    "notes.note_updated",
    "Payload of `notes.note_updated`: the note before and after."
);
event!(
    NoteDeleted,
    "notes.note_deleted",
    "Payload of `notes.note_deleted`: `before` is the trashed note."
);
event!(
    NoteRestored,
    "notes.note_restored",
    "Payload of `notes.note_restored`: `after` is the restored note."
);
event!(
    NotePurged,
    "notes.note_purged",
    "Payload of `notes.note_purged`: `before` is the deleted note."
);

pub(crate) fn all() -> Vec<EventInfo> {
    vec![NOTE_CREATED, NOTE_UPDATED, NOTE_DELETED, NOTE_RESTORED, NOTE_PURGED]
}

/// Chủ thể (subject) của event về ghi chú `id`.
pub(crate) fn note_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("notes.note:{id}"))
}
