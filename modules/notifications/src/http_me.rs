//! Route REST của chính người dùng (dưới `/api/v1/notifications`): loại thông báo, hộp thư, tuỳ chọn
//! nhận, đăng ký đẩy; và route công khai khoá web push.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{Category, Channel, NotificationKind};
use crate::entity::{DeviceToken, Preference, PushSubscription};
use crate::me::{
    NewDeviceToken, NewPushSubscription, PreferenceChange, device_token_not_found,
    push_subscription_not_found,
};
use crate::service::NotificationsService;

pub(crate) fn routes(service: Arc<NotificationsService>) -> Routes {
    // Tắt thông báo làm được bất cứ lúc nào, kể cả khi khách chỉ đọc; bật lại là việc thường (`set_preferences` tự chặn).
    let refusals = routes![set_my_preferences].allowed_while_read_only();
    routes![
        list_kinds,
        my_preferences,
        add_push_subscription,
        remove_push_subscription,
        list_device_tokens,
        add_device_token,
        remove_device_token,
        web_push_key,
    ]
    .merge(refusals)
    .with_state(service)
}

// ---- Loại thông báo ------------------------------------------------------------------------------

/// A notification kind declared by a module.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationKindInfo)]
pub(crate) struct KindResponse {
    /// `<module>.<name>`, e.g. `orders.order_shipped`.
    key: String,
    category: Category,
    /// Channels this kind may go to.
    channels: Vec<Channel>,
    /// `true` for security notifications: they cannot be turned off.
    locked: bool,
    /// `true` when only the server sends this kind (every security kind, and kinds whose text speaks for the
    /// system): `POST /messages`, `POST /messages/email` and the MCP send tools refuse it (422, `automatic`).
    server_only: bool,
    /// Key of the `privacy` purpose the recipient must consent to; absent when no consent is needed. Without a
    /// consent that counts at sending time, every channel is skipped with `no_consent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consent_purpose: Option<String>,
}

pub(crate) fn describe_kind(kind: &NotificationKind) -> KindResponse {
    KindResponse {
        key: kind.key().to_owned(),
        category: kind.category,
        channels: kind.channels.to_vec(),
        locked: kind.category == Category::Security,
        server_only: kind.is_server_only(),
        consent_purpose: kind.consent.map(str::to_owned),
    }
}

/// List the notification kinds.
///
/// Any signed-in user. For a preferences page: every kind, its category and channels. By key
/// unless `order=desc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/kinds",
    signed_in,
    operation_id = "list_notification_kinds",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the declared kinds, by key.", body = Page<KindResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_kinds(
    State(service): State<Arc<NotificationsService>>,
    _principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<KindResponse>, Error> {
    kind_page(&service, &PageRequest::try_from(page)?)
}

/// Một trang loại thông báo theo khoá (REST `GET /kinds` và tool `notifications.list_kinds` cùng gọi). Loại do
/// module khai trong code (sổ loại), không nằm trong database: `page_of` theo khoá (duy nhất).
pub(crate) fn kind_page(
    service: &NotificationsService,
    page: &PageRequest,
) -> Result<Page<KindResponse>, Error> {
    let kinds = service.kinds.all().iter().map(describe_kind).collect();
    page_of(kinds, |kind: &KindResponse| kind.key.clone(), page)
}

// ---- Tuỳ chọn nhận -------------------------------------------------------------------------------

/// Whether you get a kind on one channel.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationChannelPreference)]
pub(crate) struct ChannelPreference {
    channel: Channel,
    enabled: bool,
    /// Security notifications cannot be turned off.
    locked: bool,
}

/// Your choices for one kind (a kind setting wins over the category setting; no setting: on).
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationKindPreference)]
pub(crate) struct KindPreference {
    kind: String,
    category: Category,
    channels: Vec<ChannelPreference>,
}

fn effective(kinds: &[NotificationKind], rows: &[Preference]) -> Vec<KindPreference> {
    let stored: HashMap<(&str, &str), bool> =
        rows.iter().map(|row| ((row.target.as_str(), row.channel.as_str()), row.enabled)).collect();
    kinds
        .iter()
        .map(|kind| {
            let kind_target = format!("kind:{}", kind.key());
            let category_target = format!("category:{}", kind.category.as_str());
            let locked = kind.category == Category::Security;
            let channels = kind
                .channels
                .iter()
                .map(|channel| {
                    let name = channel.as_str();
                    let enabled = locked
                        || stored
                            .get(&(kind_target.as_str(), name))
                            .or_else(|| stored.get(&(category_target.as_str(), name)))
                            .copied()
                            .unwrap_or(true);
                    ChannelPreference { channel: *channel, enabled, locked }
                })
                .collect();
            KindPreference { kind: kind.key().to_owned(), category: kind.category, channels }
        })
        .collect()
}

/// One change of your choices.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationPreferenceChange)]
pub(crate) struct PreferenceItem {
    /// `kind:<key>` (one kind) or `category:<security|transactional>` (every kind of it).
    #[schema(example = "category:transactional")]
    pub(crate) target: String,
    /// `email`, `sms`, `web_push`, `in_app` or `mobile_push`.
    #[schema(example = "email")]
    pub(crate) channel: String,
    /// `true`: you get it on this channel; `false`: you do not (not allowed for security notifications).
    pub(crate) enabled: bool,
}

/// Changes of your choices.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationPreferencesRequest)]
pub(crate) struct PreferencesRequest {
    pub(crate) items: Vec<PreferenceItem>,
}

impl PreferencesRequest {
    pub(crate) fn into_changes(self) -> Vec<PreferenceChange> {
        self.items
            .into_iter()
            .map(|item| PreferenceChange {
                target: item.target,
                channel: item.channel,
                enabled: item.enabled,
            })
            .collect()
    }
}

/// List which notifications you get.
///
/// Any signed-in user. Every kind with each of its channels, on or off. By kind unless
/// `order=desc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/me/preferences",
    signed_in,
    operation_id = "list_my_notification_preferences",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of your choices per kind and channel, by kind.", body = Page<KindPreference>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn my_preferences(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<KindPreference>, Error> {
    preference_page(&service, &tenant, &principal, &PageRequest::try_from(page)?).await
}

/// Một trang lựa chọn của người gọi theo loại (REST `GET /me/preferences` và tool
/// `notifications.list_my_notification_preferences` cùng gọi).
pub(crate) async fn preference_page(
    service: &NotificationsService,
    tenant: &TenantContext,
    principal: &Principal,
    page: &PageRequest,
) -> Result<Page<KindPreference>, Error> {
    let rows = service.my_preferences(tenant, principal).await?;
    // Một dòng mỗi loại thông báo (sổ loại trong code), ghép với lựa chọn đã lưu của người gọi (vài dòng):
    // danh sách dựng từ code nên `page_of` theo khoá loại.
    page_of(effective(&service.kinds.all(), &rows), |item| item.kind.clone(), page)
}

/// What was saved.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationPreferencesSaved)]
pub(crate) struct PreferencesSaved {
    /// Number of choices saved (one per item). Read the result with `GET /me/preferences`.
    pub(crate) saved: usize,
}

/// Choose which notifications you get.
///
/// Any signed-in user. Security notifications cannot be turned off. Every item is saved or none (one
/// transaction); read your choices after the change with `GET /me/preferences`.
#[endpoint(
    put,
    path = "/me/preferences",
    signed_in,
    operation_id = "set_my_notification_preferences",
    request_body = PreferencesRequest,
    responses(
        (status = 200, description = "How many choices were saved.", body = Data<PreferencesSaved>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "A choice turns something on while the tenant is read-only (`tenant_read_only`); turning off always works.", body = Problem),
        (status = 422, description = "A value is invalid (every problem in `errors`), or a security notification would be turned off (`notifications.preference_locked`).", body = Problem),
    )
)]
async fn set_my_preferences(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<PreferencesRequest>,
) -> Result<Data<PreferencesSaved>, Error> {
    let saved = service.set_preferences(&tenant, &principal, input.into_changes()).await?;
    Ok(Data { data: PreferencesSaved { saved } })
}

// ---- Đẩy -----------------------------------------------------------------------------------------

/// Keys of a browser push subscription.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationPushKeys)]
pub(crate) struct PushKeys {
    /// P-256 public key of the browser (base64url).
    pub(crate) p256dh: String,
    /// Authentication secret (base64url).
    #[schema(write_only)]
    pub(crate) auth: String,
}

/// A browser push subscription (`PushSubscription.toJSON()` of the browser).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationPushSubscriptionRequest)]
pub(crate) struct PushSubscriptionRequest {
    #[schema(example = "https://fcm.googleapis.com/fcm/send/abc")]
    pub(crate) endpoint: String,
    pub(crate) keys: PushKeys,
    /// Ignored when sent (some browsers add it).
    #[serde(rename = "expirationTime", default)]
    #[schema(value_type = Option<i64>)]
    pub(crate) expiration_time: Option<serde_json::Value>,
    /// Shown in your device list.
    pub(crate) user_agent: Option<String>,
}

impl PushSubscriptionRequest {
    pub(crate) fn into_new(self) -> NewPushSubscription {
        // `expirationTime` chỉ được nhận cho khớp `PushSubscription.toJSON()`, không dùng.
        let _ = self.expiration_time;
        NewPushSubscription {
            endpoint: self.endpoint,
            p256dh: self.keys.p256dh,
            auth: self.keys.auth,
            user_agent: self.user_agent,
        }
    }
}

/// A registered browser.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationPushSubscription)]
pub(crate) struct PushSubscriptionResponse {
    id: Uuid,
    endpoint: String,
    user_agent: Option<String>,
    created_at: Timestamp,
    last_used_at: Option<Timestamp>,
}

impl From<PushSubscription> for PushSubscriptionResponse {
    fn from(row: PushSubscription) -> Self {
        PushSubscriptionResponse {
            id: row.id,
            endpoint: row.endpoint,
            user_agent: row.user_agent,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
        }
    }
}

/// Register this browser for push notifications.
///
/// Any signed-in user. Registering the same browser again updates it. The endpoint must be on a push service the server
/// allows (`AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS`), else 422 `notifications.push_subscription_invalid`.
#[endpoint(
    post,
    path = "/me/push-subscriptions",
    signed_in,
    operation_id = "add_my_push_subscription",
    request_body = PushSubscriptionRequest,
    responses(
        (status = 201, description = "The subscription.", body = Data<PushSubscriptionResponse>, headers(("Location" = String, description = "Path of the subscription."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "Not a valid subscription; code `notifications.push_subscription_invalid`.", body = Problem),
    )
)]
async fn add_push_subscription(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<PushSubscriptionRequest>,
) -> Result<Created<PushSubscriptionResponse>, Error> {
    let row = service.add_push_subscription(&tenant, &principal, input.into_new()).await?;
    Ok(Created::new(format!("/notifications/me/push-subscriptions/{}", row.id), row.into()))
}

/// Stop push notifications to a browser.
///
/// Any signed-in user, for their own subscriptions.
#[endpoint(
    delete,
    path = "/me/push-subscriptions/{id}",
    signed_in,
    operation_id = "remove_my_push_subscription",
    params(("id" = Uuid, Path, description = "Id of the subscription.")),
    responses(
        (status = 204, description = "Removed."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "Not one of your subscriptions; code `notifications.push_subscription_not_found`.", body = Problem),
    )
)]
async fn remove_push_subscription(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    remove_my_push_subscription(&service, &tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Gỡ đăng ký web push của chính người gọi (REST và tool cùng gọi); không phải của họ → 404.
pub(crate) async fn remove_my_push_subscription(
    service: &NotificationsService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<(), Error> {
    let removed = service
        .remove_push_subscription(
            tenant,
            Actor::from(principal),
            id,
            principal.user_id(),
            "removed",
        )
        .await?;
    if removed { Ok(()) } else { Err(push_subscription_not_found()) }
}

/// A mobile device to register.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationDeviceTokenRequest)]
pub(crate) struct DeviceTokenRequest {
    /// `ios` or `android`.
    platform: String,
    /// The push token from FCM or APNs.
    #[schema(write_only)]
    token: String,
    /// Bundle id / package name of the app.
    app_id: String,
    /// `en` or `vi`.
    locale: Option<String>,
}

impl DeviceTokenRequest {
    pub(crate) fn into_new(self) -> NewDeviceToken {
        NewDeviceToken {
            platform: self.platform,
            token: self.token,
            app_id: self.app_id,
            locale: self.locale,
        }
    }
}

/// A registered mobile device (the token is never shown again).
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationDeviceToken)]
pub(crate) struct DeviceTokenResponse {
    id: Uuid,
    platform: String,
    app_id: String,
    locale: Option<String>,
    created_at: Timestamp,
    last_used_at: Option<Timestamp>,
}

impl From<DeviceToken> for DeviceTokenResponse {
    fn from(row: DeviceToken) -> Self {
        DeviceTokenResponse {
            id: row.id,
            platform: row.platform,
            app_id: row.app_id,
            locale: row.locale,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
        }
    }
}

/// List your registered mobile devices.
///
/// Any signed-in user, for their own devices. Tokens are stored encrypted and never returned.
/// Newest first unless `order=asc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/me/device-tokens",
    signed_in,
    operation_id = "list_my_device_tokens",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your devices, newest first.", body = Page<DeviceTokenResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_device_tokens(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<DeviceTokenResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    let rows = service.my_device_tokens(&tenant, &principal, &page).await?;
    Ok(rows.map(DeviceTokenResponse::from))
}

/// Register this mobile device for push notifications.
///
/// Any signed-in user. Registering the same token again updates it.
#[endpoint(
    post,
    path = "/me/device-tokens",
    signed_in,
    operation_id = "add_my_device_token",
    request_body = DeviceTokenRequest,
    responses(
        (status = 201, description = "The device.", body = Data<DeviceTokenResponse>, headers(("Location" = String, description = "Path of the device."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A value is invalid; every problem in `errors`.", body = Problem),
    )
)]
async fn add_device_token(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<DeviceTokenRequest>,
) -> Result<Created<DeviceTokenResponse>, Error> {
    let row = service.add_device_token(&tenant, &principal, input.into_new()).await?;
    Ok(Created::new(format!("/notifications/me/device-tokens/{}", row.id), row.into()))
}

/// Stop push notifications to a mobile device.
///
/// Any signed-in user, for their own devices.
#[endpoint(
    delete,
    path = "/me/device-tokens/{id}",
    signed_in,
    operation_id = "remove_my_device_token",
    params(("id" = Uuid, Path, description = "Id of the device.")),
    responses(
        (status = 204, description = "Removed."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "Not one of your devices; code `notifications.device_token_not_found`.", body = Problem),
    )
)]
async fn remove_device_token(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    remove_my_device_token(&service, &tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Gỡ thiết bị di động của chính người gọi (REST và tool cùng gọi); không phải của họ → 404.
pub(crate) async fn remove_my_device_token(
    service: &NotificationsService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<(), Error> {
    let removed = service
        .remove_device_token(tenant, Actor::from(principal), id, principal.user_id(), "removed")
        .await?;
    if removed { Ok(()) } else { Err(device_token_not_found()) }
}

/// The public key browsers subscribe with.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationWebPushKey)]
pub(crate) struct WebPushKey {
    /// VAPID public key (base64url) for `PushManager.subscribe({applicationServerKey})`.
    public_key: String,
}

/// Get the web push public key.
///
/// No sign-in.
#[endpoint(
    get,
    path = "/public/web-push-key",
    public,
    operation_id = "get_web_push_key",
    responses(
        (status = 200, description = "The key.", body = Data<WebPushKey>),
        (status = 503, description = "Web push is not set up on this server; code `web_push_disabled`.", body = Problem),
    )
)]
async fn web_push_key(
    State(service): State<Arc<NotificationsService>>,
) -> Result<Data<WebPushKey>, Error> {
    Ok(Data { data: web_push_key_of(&service)? })
}

/// Khoá công khai web push (REST và tool `notifications.get_web_push_key` cùng gọi).
pub(crate) fn web_push_key_of(service: &NotificationsService) -> Result<WebPushKey, Error> {
    // Không theo gói: khoá là của máy chủ, đọc không cần đăng nhập nên chưa biết khách nào; chỉ việc gửi mới theo gói.
    let sender =
        service.web_push.get()?.ok_or_else(autoxide_kernel::unstable::push::web_push_disabled)?;
    Ok(WebPushKey { public_key: sender.public_key() })
}
