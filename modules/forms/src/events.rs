//! Event module `forms` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module (audit
//! ghi "trước / sau"). Event ghi CÙNG transaction với thay đổi.
//!
//! Event **không mang câu trả lời** hay email của người gửi: module `webhooks` chuyển mọi event
//! ra ngoài, nên payload chỉ có ID, `key` của form, trạng thái và số đếm. Hệ thống ngoài lấy
//! chi tiết qua API có permission.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const FORM_CREATED: EventInfo =
    EventInfo::of::<FormCreated>("A form was created.").about_unit();
pub(crate) const FORM_UPDATED: EventInfo =
    EventInfo::of::<FormUpdated>("A form changed (a new `version` when its fields changed).")
        .about_unit();
pub(crate) const FORM_DELETED: EventInfo =
    EventInfo::of::<FormDeleted>("A form was deleted, with all its submissions.").about_unit();
pub(crate) const SUBMISSION_RECEIVED: EventInfo = EventInfo::of::<SubmissionReceived>(
    "A submission reached the inbox: sent and accepted, or moved out of spam. Spam never raises it. No answers in the payload.",
)
.about_unit();
pub(crate) const SUBMISSION_STATUS_CHANGED: EventInfo = EventInfo::of::<SubmissionStatusChanged>(
    "A submission was marked read, archived, spam or not spam.",
)
.about_unit();
pub(crate) const SUBMISSION_DELETED: EventInfo =
    EventInfo::of::<SubmissionDeleted>("A submission was deleted by hand.").about_unit();
pub(crate) const SUBMISSIONS_ERASED: EventInfo = EventInfo::of::<SubmissionsErased>(
    "Every submission of one email address was deleted (a data subject request); the address is not in the payload.",
)
.about_tenant();
pub(crate) const SUBMISSIONS_EXPIRED: EventInfo = EventInfo::of::<SubmissionsExpired>(
    "The daily job deleted submissions past their retention time.",
)
.about_unit();
pub(crate) const SUBMISSIONS_EXPORTED: EventInfo = EventInfo::of::<SubmissionsExported>(
    "A CSV export made in the background is ready (who asked, which form, how many rows); the file holds personal data, the payload does not.",
)
.about_unit();

/// A form, as events tell it: no fields, no notification addresses.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FormSnapshot {
    /// The form.
    pub id: Uuid,
    /// The organization unit that owns the form; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The form's key (e.g. `contact`).
    pub key: String,
    /// The form's name.
    pub name: String,
    /// `open` or `closed`.
    pub status: String,
    /// The version of its fields; it grows each time the fields change.
    pub version: i32,
    /// Only in `after` of `forms.form_updated`: whether the fields changed (a new `version`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields_changed: Option<bool>,
    /// Only in `before` of `forms.form_deleted`: how many submissions were deleted with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submissions_deleted: Option<u64>,
}

/// A submission, as events tell it: no answers, no email address.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionSnapshot {
    /// The submission.
    pub id: Uuid,
    /// The organization unit that owns the form; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The form it was sent to.
    pub form_id: Uuid,
    /// That form's key.
    pub form_key: String,
    /// `new`, `read`, `archived` or `spam`.
    pub status: String,
}

/// The submissions deleted for one email address (the address itself is left out).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ErasedSubmissions {
    /// The submissions deleted.
    pub submission_ids: Vec<Uuid>,
    /// How many were deleted.
    pub count: u64,
}

/// The submissions of one form deleted past their retention time.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExpiredSubmissions {
    /// The organization unit that owns the form; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The form.
    pub form_id: Uuid,
    /// That form's key.
    pub form_key: String,
    /// How many submissions were deleted.
    pub count: u64,
    /// Which retention rule deleted them.
    pub reason: String,
}

/// A finished CSV export.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReadyExport {
    /// The export.
    pub export_id: Uuid,
    /// The organization unit that owns the form; `null`: the whole tenant, or the form is gone.
    pub org_id: Option<Uuid>,
    /// How many submissions the file holds.
    pub row_count: u64,
}

/// Payload of `forms.submissions_erased`: what was deleted; there is no `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionsErased {
    /// The submissions deleted.
    pub before: ErasedSubmissions,
}

/// Payload of `forms.submissions_expired`: what was deleted; there is no `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionsExpired {
    /// The submissions deleted.
    pub before: ExpiredSubmissions,
}

/// Payload of `forms.submissions_exported`: the export now ready; there is no `before`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionsExported {
    /// The export.
    pub after: ReadyExport,
}

/// Một loại event có payload `Change<snapshot>`.
macro_rules! event {
    ($kind:ident, $snapshot:ty, $name:literal) => {
        #[doc = concat!("Payload of `", $name, "`: the record before and after.")]
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<$snapshot>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(FormCreated, FormSnapshot, "forms.form_created");
event!(FormUpdated, FormSnapshot, "forms.form_updated");
event!(FormDeleted, FormSnapshot, "forms.form_deleted");
event!(SubmissionReceived, SubmissionSnapshot, "forms.submission_received");
event!(SubmissionStatusChanged, SubmissionSnapshot, "forms.submission_status_changed");
event!(SubmissionDeleted, SubmissionSnapshot, "forms.submission_deleted");

impl Event for SubmissionsErased {
    const NAME: &'static str = "forms.submissions_erased";
}

impl Event for SubmissionsExpired {
    const NAME: &'static str = "forms.submissions_expired";
}

impl Event for SubmissionsExported {
    const NAME: &'static str = "forms.submissions_exported";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        FORM_CREATED,
        FORM_UPDATED,
        FORM_DELETED,
        SUBMISSION_RECEIVED,
        SUBMISSION_STATUS_CHANGED,
        SUBMISSION_DELETED,
        SUBMISSIONS_ERASED,
        SUBMISSIONS_EXPIRED,
        SUBMISSIONS_EXPORTED,
    ]
}

/// Chủ thể (subject) của event về form `id`.
pub(crate) fn form_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("forms.form:{id}"))
}

/// Chủ thể của event về bài gửi `id`.
pub(crate) fn submission_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("forms.submission:{id}"))
}

/// Event của module, kèm câu "hoạt động gần đây" (bước 51 P5) cho những event người dùng cần thấy.
pub(crate) fn with_activity() -> Vec<EventInfo> {
    all()
        .into_iter()
        .map(|event| match event.name() {
            "forms.form_created" => event.activity(
                "{actor} created the form “{name}”",
                crate::permissions::FORMS_READ.permission(),
            ),
            "forms.submission_received" => event
                .activity("A new submission came in", crate::permissions::FORMS_READ.permission()),
            _ => event,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        let (form, unit) = (Uuid::now_v7(), Uuid::now_v7());
        let snapshot = |fields_changed, submissions_deleted| FormSnapshot {
            id: form,
            org_id: None,
            key: "contact".into(),
            name: "Contact".into(),
            status: "open".into(),
            version: 2,
            fields_changed,
            submissions_deleted,
        };
        let plain = json!({
            "id": form, "org_id": null, "key": "contact", "name": "Contact", "status": "open", "version": 2,
        });
        let updated =
            FormUpdated(Change::updated(snapshot(None, None), snapshot(Some(true), None)));
        let mut changed = plain.clone();
        changed["fields_changed"] = json!(true);
        assert_eq!(
            serde_json::to_value(&updated).unwrap(),
            json!({"before": plain, "after": changed})
        );
        let deleted = FormDeleted(Change::deleted(snapshot(None, Some(3))));
        let mut gone = plain.clone();
        gone["submissions_deleted"] = json!(3);
        assert_eq!(serde_json::to_value(&deleted).unwrap(), json!({"before": gone}));

        let submission = Uuid::now_v7();
        let received = SubmissionReceived(Change::created(SubmissionSnapshot {
            id: submission,
            org_id: Some(unit),
            form_id: form,
            form_key: "contact".into(),
            status: "new".into(),
        }));
        assert_eq!(
            serde_json::to_value(&received).unwrap(),
            json!({"after": {
                "id": submission, "org_id": unit, "form_id": form, "form_key": "contact", "status": "new",
            }})
        );
        let erased = SubmissionsErased {
            before: ErasedSubmissions { submission_ids: vec![submission], count: 1 },
        };
        assert_eq!(
            serde_json::to_value(&erased).unwrap(),
            json!({"before": {"submission_ids": [submission], "count": 1}})
        );
        let expired = SubmissionsExpired {
            before: ExpiredSubmissions {
                org_id: None,
                form_id: form,
                form_key: "contact".into(),
                count: 4,
                reason: "retention".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&expired).unwrap(),
            json!({"before": {
                "org_id": null, "form_id": form, "form_key": "contact", "count": 4, "reason": "retention",
            }})
        );
        let exported = SubmissionsExported {
            after: ReadyExport { export_id: form, org_id: None, row_count: 7 },
        };
        assert_eq!(
            serde_json::to_value(&exported).unwrap(),
            json!({"after": {"export_id": form, "org_id": null, "row_count": 7}})
        );
    }
}
