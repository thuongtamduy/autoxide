//! Event module `comments` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module (audit
//! ghi "trước / sau"). Event ghi CÙNG transaction với thay đổi.
//!
//! Event **không mang chữ bình luận, tên hay email**: module `webhooks` chuyển mọi event ra ngoài,
//! nên payload chỉ có ID, đích, trạng thái và số đếm — đủ để website làm mới cache. Hệ thống
//! ngoài lấy chi tiết qua API có permission.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

/// A comment, as events tell it. No text, name or email.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CommentSummary {
    /// The comment.
    pub id: Uuid,
    /// The kind of record the comment is about.
    pub target_type: String,
    /// The record the comment is about.
    pub target_id: String,
    /// The first comment of the thread (itself for a top-level comment).
    pub root_id: Uuid,
    /// The comment it answers; `null` for a top-level comment.
    pub parent_id: Option<Uuid>,
    /// The comment it replies to; `null` when it replies to none.
    pub reply_to_id: Option<Uuid>,
    /// Who wrote it (`user` or `guest`).
    pub author_kind: String,
    /// `published`, `pending`, `spam` or `deleted`.
    pub status: String,
}

/// How a comment looks after it was deleted: stated by `after` of `comments.comment_deleted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentDeletedAfter {
    /// `false`: its author deleted it and its place in the thread stays (the comment's
    /// summary is stated too); `true`: a moderator deleted it for good.
    pub hard: bool,
    /// How many comments were deleted (stated only for `hard: true`: the comment and its replies).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// The deleted comment (stated only for `hard: false`).
    #[serde(flatten)]
    pub summary: Option<CommentSummary>,
}

/// Payload of `comments.comment_deleted`: `before` is the comment as it was.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentDeletedSnapshot {
    /// The comment before it was deleted.
    pub before: CommentSummary,
    /// What it became.
    pub after: CommentDeletedAfter,
}

/// A target that takes comments, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TargetSnapshot {
    /// The kind of record.
    pub target_type: String,
    /// The record.
    pub target_id: String,
    /// `open` or `closed`.
    pub state: String,
    /// Whether the comments of the target are hidden too.
    pub hidden: bool,
    /// When the target closes by itself; `null` when it does not.
    pub closes_at: Option<Timestamp>,
}

/// A ban, as events tell it. Never carries the banned value (email, network fingerprint).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BanSummary {
    /// The ban.
    pub id: Uuid,
    /// What is banned (`user`, `email` or `fingerprint`).
    pub kind: String,
    /// When the ban ends; `null` when it does not.
    pub until: Option<Timestamp>,
}

/// Comments (and follows) cleared for one email address. The address is not in the payload.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ErasedComments {
    /// The comments that were cleared.
    pub comment_ids: Vec<Uuid>,
    /// How many comments were cleared.
    pub count: usize,
    /// How many follows were removed; stated only for a data subject request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscriptions: Option<u64>,
    /// `user_deleted` when the account was deleted; absent for a data subject request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Payload of `comments.comments_erased`: only `before` (what was cleared).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ErasedSnapshot {
    /// What was cleared.
    pub before: ErasedComments,
}

/// Comments the daily job deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExpiredComments {
    /// The comments that were deleted.
    pub comment_ids: Vec<Uuid>,
    /// How many comments were deleted.
    pub count: usize,
    /// Always `retention`.
    pub reason: String,
}

/// Payload of `comments.comments_expired`: only `before`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExpiredSnapshot {
    /// What was deleted.
    pub before: ExpiredComments,
}

macro_rules! events {
    ($(($kind:ident, $snapshot:ty, $name:literal, $description:literal)),* $(,)?) => {
        $(
            /// Payload of this event.
            #[derive(Debug, Serialize, Schema)]
            pub(crate) struct $kind(pub $snapshot);

            impl Event for $kind {
                const NAME: &'static str = $name;
            }
        )*

        pub(crate) fn all() -> Vec<EventInfo> {
            vec![$(EventInfo::of::<$kind>($description)),*]
        }
    };
}

events! {
    (CommentCreated, Change<CommentSummary>, "comments.comment_created", "A comment was stored, with its status (`published`, `pending` or `spam`). No text, name or email in the payload."),
    (CommentPublished, Change<CommentSummary>, "comments.comment_published", "A comment became visible: posted without approval, or approved."),
    (CommentStatusChanged, Change<CommentSummary>, "comments.comment_status_changed", "A comment was approved, rejected, marked as spam, or held again after reports."),
    (CommentEdited, Change<CommentSummary>, "comments.comment_edited", "An author changed a comment (it may be held for approval again)."),
    (CommentDeleted, CommentDeletedSnapshot, "comments.comment_deleted", "A comment was deleted: by its author (`hard: false`, its place in the thread stays) or for good by a moderator (`hard: true`, with its replies when it starts a thread)."),
    (TargetOpened, Change<TargetSnapshot>, "comments.target_opened", "A target takes comments again."),
    (TargetClosed, Change<TargetSnapshot>, "comments.target_closed", "A target stopped taking comments (by hand, or because its owner archived or deleted it); `hidden: true` also hides its comments."),
    (BanCreated, Change<BanSummary>, "comments.ban_created", "A person was banned from commenting (by user, email or network fingerprint; the value is not in the payload)."),
    (BanDeleted, Change<BanSummary>, "comments.ban_deleted", "A ban was lifted."),
    (CommentsErased, ErasedSnapshot, "comments.comments_erased", "Every comment written with one email address was cleared (a data subject request); the address is not in the payload."),
    (CommentsExpired, ExpiredSnapshot, "comments.comments_expired", "The daily job deleted comments that waited for approval or were spam for too long."),
}

/// Chủ thể (subject) của event về bình luận `id`.
pub(crate) fn comment_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("comments.comment:{id}"))
}

/// Chủ thể của event về đích (`target_type`, `target_id`).
pub(crate) fn target_subject(kind: &str, id: &str) -> Option<String> {
    Some(format!("comments.target:{kind}:{id}"))
}

/// Chủ thể của event về lệnh cấm `id`.
pub(crate) fn ban_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("comments.ban:{id}"))
}

/// Event của module, kèm câu "hoạt động gần đây" (bước 51 P5) cho những event người dùng cần thấy.
pub(crate) fn with_activity() -> Vec<EventInfo> {
    all()
        .into_iter()
        .map(|event| match event.name() {
            // Stream SSE (bước 40 P5): hàng chờ kiểm duyệt cập nhật ngay.
            "comments.comment_created" => event
                .activity("A new comment came in", crate::permissions::COMMENTS_READ)
                .streamable(crate::permissions::COMMENTS_MODERATE),
            "comments.comment_status_changed" => {
                event.activity("{actor} moderated a comment", crate::permissions::COMMENTS_READ)
            }
            _ => event,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn value<T: Serialize>(payload: &T) -> Value {
        serde_json::to_value(payload).unwrap()
    }

    fn summary(id: Uuid) -> CommentSummary {
        CommentSummary {
            id,
            target_type: "content.post".to_owned(),
            target_id: "p1".to_owned(),
            root_id: id,
            parent_id: None,
            reply_to_id: None,
            author_kind: "user".to_owned(),
            status: "published".to_owned(),
        }
    }

    fn summary_json(id: Uuid) -> Value {
        json!({"id": id, "target_type": "content.post", "target_id": "p1", "root_id": id,
            "parent_id": null, "reply_to_id": null, "author_kind": "user", "status": "published"})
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
        let id = Uuid::now_v7();
        assert_eq!(
            value(&CommentCreated(Change::created(summary(id)))),
            json!({"after": summary_json(id)})
        );
        assert_eq!(
            value(&CommentEdited(Change::updated(summary(id), summary(id)))),
            json!({"before": summary_json(id), "after": summary_json(id)})
        );
        // Tác giả xoá: `after` là tóm tắt cộng `hard: false`; người kiểm duyệt xoá hẳn: `hard: true` và số lượng.
        let by_author = CommentDeletedSnapshot {
            before: summary(id),
            after: CommentDeletedAfter { hard: false, count: None, summary: Some(summary(id)) },
        };
        let mut after = summary_json(id);
        after["hard"] = json!(false);
        assert_eq!(
            value(&CommentDeleted(by_author)),
            json!({"before": summary_json(id), "after": after})
        );
        let by_moderator = CommentDeletedSnapshot {
            before: summary(id),
            after: CommentDeletedAfter { hard: true, count: Some(3), summary: None },
        };
        assert_eq!(
            value(&CommentDeleted(by_moderator)),
            json!({"before": summary_json(id), "after": {"hard": true, "count": 3}})
        );
        let target = |state: &str| TargetSnapshot {
            target_type: "content.post".to_owned(),
            target_id: "p1".to_owned(),
            state: state.to_owned(),
            hidden: false,
            closes_at: None,
        };
        assert_eq!(
            value(&TargetClosed(Change::updated(target("open"), target("closed")))),
            json!({"before": {"target_type": "content.post", "target_id": "p1", "state": "open",
                    "hidden": false, "closes_at": null},
                   "after": {"target_type": "content.post", "target_id": "p1", "state": "closed",
                    "hidden": false, "closes_at": null}})
        );
        let ban = BanSummary { id, kind: "email".to_owned(), until: None };
        assert_eq!(
            value(&BanDeleted(Change::deleted(ban))),
            json!({"before": {"id": id, "kind": "email", "until": null}})
        );
        // Xoá theo yêu cầu: có `subscriptions`; xoá theo tài khoản: có `reason`.
        let request = ErasedSnapshot {
            before: ErasedComments {
                comment_ids: vec![id],
                count: 1,
                subscriptions: Some(2),
                reason: None,
            },
        };
        assert_eq!(
            value(&CommentsErased(request)),
            json!({"before": {"comment_ids": [id], "count": 1, "subscriptions": 2}})
        );
        let account = ErasedSnapshot {
            before: ErasedComments {
                comment_ids: vec![id],
                count: 1,
                subscriptions: None,
                reason: Some("user_deleted".to_owned()),
            },
        };
        assert_eq!(
            value(&CommentsErased(account)),
            json!({"before": {"comment_ids": [id], "count": 1, "reason": "user_deleted"}})
        );
        let expired = ExpiredSnapshot {
            before: ExpiredComments {
                comment_ids: vec![id],
                count: 1,
                reason: "retention".to_owned(),
            },
        };
        assert_eq!(
            value(&CommentsExpired(expired)),
            json!({"before": {"comment_ids": [id], "count": 1, "reason": "retention"}})
        );
    }
}
