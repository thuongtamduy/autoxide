//! Tool MCP của chính người gọi: số tin chưa đọc, tuỳ chọn nhận, đăng ký web push, thiết bị di động, khoá web push.
//! Cùng service, cùng kiểu đầu vào và cùng tham số trang với REST (`/me/…`); mỗi tool truyền `principal` vào service,
//! chỉ chạm dữ liệu của người gọi.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, NoInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::http_inbox::UnreadCount;
use crate::http_me::{
    DeviceTokenRequest, DeviceTokenResponse, KindPreference, PreferenceItem, PreferencesRequest,
    PreferencesSaved, PushKeys, PushSubscriptionRequest, PushSubscriptionResponse, WebPushKey,
    preference_page, remove_my_device_token, remove_my_push_subscription, web_push_key_of,
};
use crate::service::NotificationsService;
use crate::tools::ListPage;

/// Which of your records.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsRecordInput)]
pub(crate) struct RecordInput {
    /// Id of one of your browser subscriptions or devices.
    id: Uuid,
}

/// Changes of your choices (same body as `PUT /me/preferences`).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsPreferencesInput)]
pub(crate) struct PreferencesInput {
    /// 1 to 200 changes.
    // `inline`: MCP client không giải được `$ref`, nên schema của phần tử nằm ngay trong tool.
    #[schema(inline)]
    items: Vec<PreferenceItem>,
}

/// A browser push subscription (same body as `POST /me/push-subscriptions`: the browser's
/// `PushSubscription.toJSON()`).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsPushSubscriptionInput)]
pub(crate) struct PushSubscriptionInput {
    /// The push service URL of the browser (https, public host).
    endpoint: String,
    // Mô tả lấy từ doc của `PushKeys` (trường `inline` không mang `///` riêng).
    #[schema(inline)]
    keys: PushKeys,
    /// Ignored when sent (some browsers add it).
    #[serde(rename = "expirationTime", default)]
    #[schema(value_type = Option<i64>)]
    expiration_time: Option<serde_json::Value>,
    /// Shown in your device list.
    user_agent: Option<String>,
}

pub(crate) fn all(service: &Arc<NotificationsService>) -> Vec<Tool> {
    let (unread, preferences, set_preferences) =
        (service.clone(), service.clone(), service.clone());
    let (add_push, remove_push, push_key) = (service.clone(), service.clone(), service.clone());
    let (add_device, remove_device) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "count_my_unread_notifications",
            "Count your unread in-app notifications (those marked done are not counted).",
            move |tenant: TenantContext, principal: Principal, _input: NoInput| {
                let service = unread.clone();
                async move {
                    let unread = service.unread_count(&tenant, &principal).await?;
                    Ok::<UnreadCount, Error>(UnreadCount { unread })
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "list_my_notification_preferences",
            "List which notifications you get: every kind with each of its channels, `enabled` and \
             `locked` (security cannot be turned off). By kind; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListPage| {
                let service = preferences.clone();
                async move {
                    // Cùng kiểu tham số trang với REST (`NaturalOrderPageQuery`, theo khoá loại).
                    let page = input.natural()?;
                    preference_page(&service, &tenant, &principal, &page).await
                        as Result<Page<KindPreference>, Error>
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "set_my_notification_preferences",
            "Turn notifications on or off for you: `items` (1 to 200), each `target` (`kind:<key>` or \
             `category:<security|transactional>`; a kind setting beats its category), `channel` and \
             `enabled`. Security notifications cannot be turned off (`notifications.preference_locked`). \
             Returns how many were saved; read them back with `list_my_notification_preferences`.",
            move |tenant: TenantContext, principal: Principal, input: PreferencesInput| {
                let service = set_preferences.clone();
                async move {
                    let changes = PreferencesRequest { items: input.items }.into_changes();
                    let saved = service.set_preferences(&tenant, &principal, changes).await?;
                    Ok::<PreferencesSaved, Error>(PreferencesSaved { saved })
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
        Tool::new(
            "get_web_push_key",
            "Get the public key a browser subscribes to web push with \
             (`PushManager.subscribe({applicationServerKey})`). Error `web_push_disabled` when the server \
             has no web push.",
            move |_tenant: TenantContext, _principal: Principal, _input: NoInput| {
                let service = push_key.clone();
                async move { web_push_key_of(&service) as Result<WebPushKey, Error> }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "add_my_push_subscription",
            "Register a browser of yours for web push (the browser's `PushSubscription.toJSON()`: \
             `endpoint`, `keys.p256dh`, `keys.auth`). Registering the same browser again updates it.",
            move |tenant: TenantContext, principal: Principal, input: PushSubscriptionInput| {
                let service = add_push.clone();
                async move {
                    let request = PushSubscriptionRequest {
                        endpoint: input.endpoint,
                        keys: input.keys,
                        expiration_time: input.expiration_time,
                        user_agent: input.user_agent,
                    };
                    let row =
                        service.add_push_subscription(&tenant, &principal, request.into_new()).await?;
                    Ok::<PushSubscriptionResponse, Error>(row.into())
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
        Tool::new(
            "remove_my_push_subscription",
            "Stop web push to one of your browsers (`notifications.push_subscription_not_found` when it \
             is not yours). Register it again any time.",
            move |tenant: TenantContext, principal: Principal, input: RecordInput| {
                let service = remove_push.clone();
                async move {
                    remove_my_push_subscription(&service, &tenant, &principal, input.id).await?;
                    Ok::<Deleted, Error>(Deleted::new(input.id))
                }
            },
        )
        .for_any_signed_in(),
        Tool::new(
            "add_my_device_token",
            "Register a mobile device of yours for push: `platform` (`ios`, `android`), the FCM / APNs \
             `token`, `app_id` and optional `locale`. The token is stored encrypted and never shown again; \
             registering the same token again updates it.",
            move |tenant: TenantContext, principal: Principal, input: DeviceTokenRequest| {
                let service = add_device.clone();
                async move {
                    let row = service.add_device_token(&tenant, &principal, input.into_new()).await?;
                    Ok::<DeviceTokenResponse, Error>(row.into())
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
        Tool::new(
            "remove_my_device_token",
            "Stop push to one of your mobile devices (`notifications.device_token_not_found` when it is \
             not yours). Register it again any time.",
            move |tenant: TenantContext, principal: Principal, input: RecordInput| {
                let service = remove_device.clone();
                async move {
                    remove_my_device_token(&service, &tenant, &principal, input.id).await?;
                    Ok::<Deleted, Error>(Deleted::new(input.id))
                }
            },
        )
        .for_any_signed_in(),
    ]
}
