//! Event module `newsletter` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module
//! (audit ghi "trước / sau"). Event ghi CÙNG transaction với thay đổi.
//!
//! Event **không mang địa chỉ email** hay tên người đăng ký: module `webhooks` chuyển mọi event ra
//! ngoài, nên payload chỉ có ID, `key` của danh sách, trạng thái và số đếm. Hệ thống ngoài lấy
//! chi tiết qua API có permission.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

/// A mailing list.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ListSnapshot {
    /// The list.
    pub id: Uuid,
    /// The key of the list.
    pub key: String,
    /// Whether anyone can join from the public form.
    pub public: bool,
    /// Whether joining needs a confirmation by mail.
    pub double_opt_in: bool,
    /// What the list does for new posts (`off`, `draft` or `send`).
    pub new_posts: String,
}

/// A list that was deleted.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ListDeletedSnapshot {
    /// The list, as before the deletion.
    #[serde(flatten)]
    pub list: ListSnapshot,
    /// How many subscriptions went with it.
    pub subscriptions_deleted: u64,
}

/// A subscriber. No address, name or attributes.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SubscriberSnapshot {
    /// The subscriber.
    pub id: Uuid,
    /// `active` or `blocked`.
    pub status: String,
    /// The language of the subscriber.
    pub locale: String,
}

/// A subscription of a subscriber to a list.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SubscriptionSnapshot {
    /// The subscriber.
    pub subscriber_id: Uuid,
    /// The list.
    pub list_id: Uuid,
    /// The key of the list.
    pub list_key: String,
    /// `unconfirmed`, `confirmed` or `unsubscribed`.
    pub status: String,
}

/// What an import did; counts only.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ImportSnapshot {
    /// The lists the subscribers were imported into.
    pub list_ids: Vec<Uuid>,
    /// Subscribers that did not exist and were created.
    pub created: u64,
    /// Subscriptions that were made or confirmed.
    pub subscribed: u64,
    /// Subscribers already on the lists, left as they were.
    pub unchanged: u64,
    /// Subscribers who had left a list and were not put back.
    pub kept_unsubscribed: u64,
}

/// A subscriber that was erased; the address is not here.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ErasedSnapshot {
    /// The subscriber.
    pub id: Uuid,
    /// How many subscriptions were deleted.
    pub subscriptions: u64,
    /// How many deliveries were deleted.
    pub deliveries: u64,
}

/// What the daily job deleted.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ExpiredSnapshot {
    /// Unconfirmed subscriptions deleted.
    pub subscriptions: u64,
    /// Subscribers left without any subscription or delivery, deleted.
    pub subscribers: u64,
}

/// A line of the suppression list; the address is not here.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SuppressionSnapshot {
    /// The suppression.
    pub id: Uuid,
    /// Why the address is suppressed (`hard_bounce`, `soft_bounce`, `complaint` or `manual`).
    pub reason: String,
}

/// A campaign. No mail content.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CampaignSnapshot {
    /// The campaign.
    pub id: Uuid,
    /// The list it goes to.
    pub list_id: Uuid,
    /// The status of the campaign.
    pub status: String,
    /// Whether it is advertising mail.
    pub advertising: bool,
    /// When it is to start sending; `null` when it is not scheduled.
    pub scheduled_at: Option<Timestamp>,
    /// What created it (`content.entry` for a new post); `null` for one made by hand.
    pub source: Option<String>,
    /// The record it was created for; `null` for one made by hand.
    pub source_ref: Option<String>,
}

/// Recipients of a campaign by delivery status.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CampaignCounts {
    /// All recipients.
    pub total: u64,
    /// Mails sent.
    pub sent: u64,
    /// Mails that failed.
    pub failed: u64,
    /// Mails skipped.
    pub skipped: u64,
}

/// A campaign that was handled for every recipient.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CampaignSentSnapshot {
    /// The campaign, with `status` `sent`.
    #[serde(flatten)]
    pub campaign: CampaignSnapshot,
    /// Recipients by delivery status.
    pub counts: CampaignCounts,
}

/// A campaign before it finished and after.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CampaignSentChange {
    /// The campaign while it was sending.
    pub before: CampaignSnapshot,
    /// The campaign as it finished, with the counts.
    pub after: CampaignSentSnapshot,
}

/// Cài `Event` cho một kiểu payload (tên + `Change<Snapshot>`) và dựng `all()` từ mô tả.
macro_rules! events {
    ($(($kind:ident, $payload:ty, $name:literal, $description:literal)),* $(,)?) => {
        $(
            /// Payload of this event.
            #[derive(Debug, Clone, Serialize, Schema)]
            pub(crate) struct $kind(pub $payload);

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
    (ListCreated, Change<ListSnapshot>, "newsletter.list_created", "A list was created."),
    (ListUpdated, Change<ListSnapshot>, "newsletter.list_updated", "A list changed."),
    (ListDeleted, Change<ListDeletedSnapshot>, "newsletter.list_deleted", "A list was deleted, with its subscriptions."),
    (SubscriptionRequested, Change<SubscriptionSnapshot>, "newsletter.subscription_requested", "Someone asked to join a list that needs confirming; a confirmation mail may be on its way. No address in the payload."),
    (SubscriptionConfirmed, Change<SubscriptionSnapshot>, "newsletter.subscription_confirmed", "A subscription is confirmed: by the confirmation link, at once on a list without double opt-in, by an import or from the preferences page."),
    (SubscriptionUnsubscribed, Change<SubscriptionSnapshot>, "newsletter.subscription_unsubscribed", "A subscriber left a list (one-click link, preferences page or an admin)."),
    (SubscriberUpdated, Change<SubscriberSnapshot>, "newsletter.subscriber_updated", "An admin changed a subscriber (name, language, blocked or not, attributes)."),
    (SubscribersImported, Change<ImportSnapshot>, "newsletter.subscribers_imported", "Subscribers were imported into lists; counts only."),
    (SubscriberErased, Change<ErasedSnapshot>, "newsletter.subscriber_erased", "Everything about a subscriber was deleted (by an admin or a data subject request); the address is not in the payload."),
    (SubscriptionsExpired, Change<ExpiredSnapshot>, "newsletter.subscriptions_expired", "The daily job deleted subscriptions left unconfirmed too long."),
    (SuppressionAdded, Change<SuppressionSnapshot>, "newsletter.suppression_added", "An address was put on the suppression list (hard bounce, complaint, soft bounces or by hand); it gets no campaign mail. No address in the payload."),
    (SuppressionRemoved, Change<SuppressionSnapshot>, "newsletter.suppression_removed", "An address was taken off the suppression list."),
    (CampaignCreated, Change<CampaignSnapshot>, "newsletter.campaign_created", "A draft campaign was created (by hand or for a new post)."),
    (CampaignUpdated, Change<CampaignSnapshot>, "newsletter.campaign_updated", "A draft or scheduled campaign changed. A scheduled one goes back to `draft` (see `status` and `scheduled_at` in `after`) and must be scheduled or sent again."),
    (CampaignDeleted, Change<CampaignSnapshot>, "newsletter.campaign_deleted", "A campaign that never sent was deleted."),
    (CampaignScheduled, Change<CampaignSnapshot>, "newsletter.campaign_scheduled", "A campaign was scheduled to start sending at `scheduled_at`."),
    (CampaignStarted, Change<CampaignSnapshot>, "newsletter.campaign_started", "A campaign started sending."),
    (CampaignPaused, Change<CampaignSnapshot>, "newsletter.campaign_paused", "Sending was paused."),
    (CampaignResumed, Change<CampaignSnapshot>, "newsletter.campaign_resumed", "Sending resumed with the recipients left."),
    (CampaignCancelled, Change<CampaignSnapshot>, "newsletter.campaign_cancelled", "A campaign was cancelled; mails not sent yet are skipped."),
    (CampaignSent, CampaignSentChange, "newsletter.campaign_sent", "Every recipient of a campaign was handled; counts by delivery status."),
}

/// Chủ thể (subject) của event về danh sách `id`.
pub(crate) fn list_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("newsletter.list:{id}"))
}

/// Chủ thể của event về người đăng ký `id`.
pub(crate) fn subscriber_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("newsletter.subscriber:{id}"))
}

/// Chủ thể của event về chiến dịch `id`.
pub(crate) fn campaign_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("newsletter.campaign:{id}"))
}

/// Chủ thể của event về một dòng của danh sách chặn.
pub(crate) fn suppression_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("newsletter.suppression:{id}"))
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
        let (id, list, subscriber) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let list_snapshot = || ListSnapshot {
            id,
            key: "news".to_owned(),
            public: true,
            double_opt_in: false,
            new_posts: "off".to_owned(),
        };
        let list_json = json!({"id": id, "key": "news", "public": true, "double_opt_in": false,
            "new_posts": "off"});
        assert_eq!(
            value(&ListCreated(Change::created(list_snapshot()))),
            json!({"after": list_json})
        );
        assert_eq!(
            value(&ListUpdated(Change::updated(list_snapshot(), list_snapshot()))),
            json!({"before": list_json, "after": list_json})
        );
        let mut deleted_json = list_json;
        deleted_json["subscriptions_deleted"] = json!(3);
        assert_eq!(
            value(&ListDeleted(Change::deleted(ListDeletedSnapshot {
                list: list_snapshot(),
                subscriptions_deleted: 3
            }))),
            json!({"before": deleted_json})
        );

        let subscription = SubscriptionSnapshot {
            subscriber_id: subscriber,
            list_id: list,
            list_key: "news".to_owned(),
            status: "confirmed".to_owned(),
        };
        assert_eq!(
            value(&SubscriptionConfirmed(Change::created(subscription))),
            json!({"after": {"subscriber_id": subscriber, "list_id": list, "list_key": "news",
                "status": "confirmed"}})
        );
        let person = || SubscriberSnapshot {
            id: subscriber,
            status: "active".to_owned(),
            locale: "vi".to_owned(),
        };
        assert_eq!(
            value(&SubscriberUpdated(Change::updated(person(), person()))),
            json!({"before": {"id": subscriber, "status": "active", "locale": "vi"},
                   "after": {"id": subscriber, "status": "active", "locale": "vi"}})
        );
        assert_eq!(
            value(&SubscribersImported(Change::created(ImportSnapshot {
                list_ids: vec![list],
                created: 1,
                subscribed: 2,
                unchanged: 3,
                kept_unsubscribed: 4,
            }))),
            json!({"after": {"list_ids": [list], "created": 1, "subscribed": 2, "unchanged": 3,
                "kept_unsubscribed": 4}})
        );
        assert_eq!(
            value(&SubscriberErased(Change::deleted(ErasedSnapshot {
                id: subscriber,
                subscriptions: 2,
                deliveries: 5
            }))),
            json!({"before": {"id": subscriber, "subscriptions": 2, "deliveries": 5}})
        );
        assert_eq!(
            value(&SubscriptionsExpired(Change::deleted(ExpiredSnapshot {
                subscriptions: 4,
                subscribers: 1
            }))),
            json!({"before": {"subscriptions": 4, "subscribers": 1}})
        );
        assert_eq!(
            value(&SuppressionAdded(Change::created(SuppressionSnapshot {
                id,
                reason: "manual".to_owned()
            }))),
            json!({"after": {"id": id, "reason": "manual"}})
        );

        // Chiến dịch: `scheduled_at` / `source` / `source_ref` luôn có khoá (null khi không có).
        let campaign = |status: &str| CampaignSnapshot {
            id,
            list_id: list,
            status: status.to_owned(),
            advertising: false,
            scheduled_at: None,
            source: None,
            source_ref: None,
        };
        let campaign_json = json!({"id": id, "list_id": list, "status": "draft",
            "advertising": false, "scheduled_at": null, "source": null, "source_ref": null});
        assert_eq!(
            value(&CampaignCreated(Change::created(campaign("draft")))),
            json!({"after": campaign_json})
        );
        let mut with_source = campaign("draft");
        with_source.source = Some("content.entry".to_owned());
        with_source.source_ref = Some("e1".to_owned());
        let mut with_source_json = campaign_json.clone();
        with_source_json["source"] = json!("content.entry");
        with_source_json["source_ref"] = json!("e1");
        assert_eq!(
            value(&CampaignDeleted(Change::deleted(with_source))),
            json!({"before": with_source_json})
        );
        let mut sent_json = campaign_json;
        sent_json["status"] = json!("sent");
        sent_json["counts"] = json!({"total": 4, "sent": 3, "failed": 1, "skipped": 0});
        assert_eq!(
            value(&CampaignSent(CampaignSentChange {
                before: campaign("sending"),
                after: CampaignSentSnapshot {
                    campaign: campaign("sent"),
                    counts: CampaignCounts { total: 4, sent: 3, failed: 1, skipped: 0 },
                },
            })),
            json!({"before": {"id": id, "list_id": list, "status": "sending",
                "advertising": false, "scheduled_at": null, "source": null, "source_ref": null},
                "after": sent_json})
        );
    }
}
