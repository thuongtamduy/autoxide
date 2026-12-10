//! Route REST giờ yên lặng và gom tin của chính người dùng (dưới `/api/v1/notifications/me/delivery-settings`).
//! Chỉ cần đăng nhập; mỗi người chỉ đọc và sửa cài đặt của mình.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::entity::DeliverySetting;
use crate::schedule::ScheduleInput;
use crate::service::NotificationsService;

pub(crate) fn routes(service: Arc<NotificationsService>) -> Routes {
    routes![my_delivery_settings, set_my_delivery_settings].with_state(service)
}

/// How often your transactional emails are bundled into one summary email.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = NotificationDigest)]
pub(crate) enum DigestChoice {
    /// Every email is sent right away.
    Off,
    /// One summary at the start of each hour (UTC hours).
    Hourly,
    /// One summary a day, at 08:00 in your time zone.
    Daily,
}

/// When and how your notifications reach you. Security notifications always go out right away.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationDeliverySettings)]
pub(crate) struct DeliverySettings {
    /// Start of your quiet hours (`HH:MM`, your time zone); `null`: no quiet hours. During quiet hours,
    /// transactional SMS and push notifications wait until they end; email and the inbox are not held.
    #[schema(example = "22:00")]
    pub quiet_start: Option<String>,
    /// End of your quiet hours (`HH:MM`); may be earlier than `quiet_start` to span midnight.
    #[schema(example = "07:00")]
    pub quiet_end: Option<String>,
    /// IANA time zone of the hours above; `null`: the time zone of your account, else UTC.
    #[schema(example = "Asia/Ho_Chi_Minh")]
    pub time_zone: Option<String>,
    #[schema(value_type = DigestChoice)]
    pub digest: String,
    /// When you last changed them; `null`: never (the defaults apply).
    pub updated_at: Option<Timestamp>,
}

impl DeliverySettings {
    pub(crate) fn of(row: DeliverySetting, stored: bool) -> Self {
        DeliverySettings {
            quiet_start: row.quiet_start,
            quiet_end: row.quiet_end,
            time_zone: row.time_zone,
            digest: row.digest,
            updated_at: stored.then_some(row.updated_at),
        }
    }
}

/// New delivery settings (they replace the old ones; a field left out goes back to its default).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationDeliverySettingsRequest)]
pub(crate) struct DeliverySettingsRequest {
    /// Start of your quiet hours, `HH:MM`; send together with `quiet_end`, or neither for no quiet hours.
    #[schema(example = "22:00")]
    pub quiet_start: Option<String>,
    /// End of your quiet hours, `HH:MM`.
    #[schema(example = "07:00")]
    pub quiet_end: Option<String>,
    /// IANA time zone, e.g. `Asia/Ho_Chi_Minh`; omit to use the time zone of your account.
    pub time_zone: Option<String>,
    /// `off` (default), `hourly` or `daily`.
    #[schema(value_type = Option<DigestChoice>)]
    pub digest: Option<String>,
}

impl DeliverySettingsRequest {
    pub(crate) fn into_input(self) -> ScheduleInput {
        ScheduleInput {
            quiet_start: self.quiet_start,
            quiet_end: self.quiet_end,
            time_zone: self.time_zone,
            digest: self.digest,
        }
    }
}

/// Get your quiet hours and email digest.
///
/// Any signed-in user. Without saved settings: no quiet hours, no digest.
#[endpoint(
    get,
    path = "/me/delivery-settings",
    signed_in,
    operation_id = "get_my_notification_delivery_settings",
    responses(
        (status = 200, description = "Your settings.", body = Data<DeliverySettings>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn my_delivery_settings(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<DeliverySettings>, Error> {
    let (row, stored) = service.my_delivery_setting(&tenant, &principal).await?;
    Ok(Data { data: DeliverySettings::of(row, stored) })
}

/// Set your quiet hours and email digest.
///
/// Any signed-in user. Replaces your settings; sending the same values again changes nothing. They apply to
/// notifications sent from now on.
#[endpoint(
    put,
    path = "/me/delivery-settings",
    signed_in,
    operation_id = "set_my_notification_delivery_settings",
    request_body = DeliverySettingsRequest,
    responses(
        (status = 200, description = "Your settings after the change.", body = Data<DeliverySettings>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A value is invalid; every problem in `errors`.", body = Problem),
    )
)]
async fn set_my_delivery_settings(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<DeliverySettingsRequest>,
) -> Result<Data<DeliverySettings>, Error> {
    let row = service.set_my_delivery_setting(&tenant, &principal, input.into_input()).await?;
    Ok(Data { data: DeliverySettings::of(row, true) })
}
