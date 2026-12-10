//! Event module `notifications` phát. Không phát event cho từng tin (audit phình; nhật ký gửi đã là
//! `notifications_messages`). Payload chỉ ID — không email, số điện thoại, endpoint hay token.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

/// Khai một event: hằng `EventInfo` từ kiểu payload đã có.
macro_rules! events {
    ($($constant:ident, $kind:ident, $name:literal, $description:literal;)*) => {
        $(
            pub(crate) const $constant: EventInfo = EventInfo::of::<$kind>($description);

            impl Event for $kind {
                const NAME: &'static str = $name;
            }
        )*

        pub(crate) fn all() -> Vec<EventInfo> {
            vec![$($constant),*]
        }
    };
}

/// Payload of `notifications.preferences_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PreferencesUpdated {
    /// The person whose preferences changed.
    pub user_id: Uuid,
    /// How many preferences changed.
    pub changes: usize,
}

/// A notification template of the tenant: which notification, channel and language.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TemplateRef {
    /// The notification kind.
    pub kind: String,
    /// `email`, `sms`, `web_push`…
    pub channel: String,
    pub locale: String,
}

/// Payload of `notifications.template_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TemplateUpdated {
    pub kind: String,
    pub channel: String,
    pub locale: String,
    /// Always `true`: the draft was saved, not published.
    pub draft: bool,
}

/// A published version of a notification template.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TemplateVersionRef {
    pub kind: String,
    pub channel: String,
    pub locale: String,
    /// The published version now in use.
    pub version: i32,
}

/// Payload of `notifications.template_published`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TemplatePublished(pub TemplateVersionRef);

/// Payload of `notifications.template_rolled_back`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TemplateRolledBack(pub TemplateVersionRef);

/// Payload of `notifications.template_unpublished`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TemplateUnpublished(pub TemplateRef);

/// Payload of `notifications.branding_updated`: empty (read the branding again).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BrandingUpdated {}

/// Payload of `notifications.push_subscription_added`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PushSubscriptionAdded {
    /// The subscription (browser) or device token (mobile).
    pub id: Uuid,
    pub user_id: Uuid,
    /// `web_push` or `mobile_push`.
    pub channel: String,
}

/// Payload of `notifications.push_subscription_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PushSubscriptionRemoved {
    /// The subscription (browser) or device token (mobile).
    pub id: Uuid,
    pub user_id: Uuid,
    /// `web_push` or `mobile_push`.
    pub channel: String,
    /// Why it was removed.
    pub reason: String,
}

/// Payload of `notifications.platform_notice_queued`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlatformNoticeQueued {
    pub notice_id: Uuid,
    /// `security` or `transactional`.
    pub category: String,
}

events! {
    PREFERENCES_UPDATED, PreferencesUpdated, "notifications.preferences_updated", "A person changed which notifications they get (`user_id`, `changes`).";
    TEMPLATE_UPDATED, TemplateUpdated, "notifications.template_updated", "The draft of a notification template was saved for the tenant (`kind`, `channel`, `locale`).";
    TEMPLATE_PUBLISHED, TemplatePublished, "notifications.template_published", "A notification template draft was published as a new version and is now in use (`kind`, `channel`, `locale`, `version`).";
    TEMPLATE_ROLLED_BACK, TemplateRolledBack, "notifications.template_rolled_back", "An older published version of a notification template is in use again (`kind`, `channel`, `locale`, `version`).";
    TEMPLATE_UNPUBLISHED, TemplateUnpublished, "notifications.template_unpublished", "A published notification template is no longer in use; the default text applies again (`kind`, `channel`, `locale`).";
    BRANDING_UPDATED, BrandingUpdated, "notifications.branding_updated", "The branding of the tenant's HTML emails changed.";
    PUSH_SUBSCRIPTION_ADDED, PushSubscriptionAdded, "notifications.push_subscription_added", "A browser or a mobile device was registered for push notifications (`id`, `user_id`, `channel`).";
    PUSH_SUBSCRIPTION_REMOVED, PushSubscriptionRemoved, "notifications.push_subscription_removed", "A browser or a mobile device stopped getting push notifications (`id`, `user_id`, `channel`, `reason`).";
    PLATFORM_NOTICE_QUEUED, PlatformNoticeQueued, "notifications.platform_notice_queued", "Platform staff queued a notice to the admins of every tenant (`notice_id`, `category`).";
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        let (id, user) = (Uuid::now_v7(), Uuid::now_v7());
        assert_eq!(serde_json::to_value(BrandingUpdated {}).unwrap(), json!({}));
        let template = || TemplateVersionRef {
            kind: "auth.welcome".into(),
            channel: "email".into(),
            locale: "vi".into(),
            version: 3,
        };
        assert_eq!(
            serde_json::to_value(TemplatePublished(template())).unwrap(),
            json!({"kind": "auth.welcome", "channel": "email", "locale": "vi", "version": 3})
        );
        let removed = PushSubscriptionRemoved {
            id,
            user_id: user,
            channel: "web_push".into(),
            reason: "gone".into(),
        };
        assert_eq!(
            serde_json::to_value(&removed).unwrap(),
            json!({"id": id, "user_id": user, "channel": "web_push", "reason": "gone"})
        );
        let draft = TemplateUpdated {
            kind: "k".into(),
            channel: "sms".into(),
            locale: "en".into(),
            draft: true,
        };
        assert_eq!(
            serde_json::to_value(&draft).unwrap(),
            json!({"kind": "k", "channel": "sms", "locale": "en", "draft": true})
        );
    }
}
