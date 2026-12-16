//! REST gửi theo nhóm (`POST /api/v1/notifications/messages/group`): mọi người giữ một permission ở một đơn vị, hay
//! mọi thành viên của một đơn vị (`members: true`). Không trả danh sách hay số người nhận.
//! Logic ở `crate::group`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Accepted, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{HolderGroup, Notification, Recipient};
use crate::service::NotificationsService;

pub(crate) fn routes(service: Arc<NotificationsService>) -> Routes {
    routes![send_group_notification].with_state(service)
}

/// A notification to everyone who holds a permission at a unit, or to every member of a unit. Give exactly one of
/// `permission` and `members: true`.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationGroupRequest)]
pub(crate) struct GroupRequest {
    /// Key of a declared kind (`GET /kinds`).
    #[schema(example = "orders.order_waiting")]
    pub(crate) kind: String,
    /// The permission the recipients hold, e.g. `orders.approve`. Leave out with `members: true`.
    #[schema(example = "orders.approve")]
    pub(crate) permission: Option<String>,
    /// `true`: the recipients are the members of the unit (every account given a role at the unit, whatever the
    /// role grants) instead of the holders of `permission`. Default `false`.
    #[serde(default)]
    pub(crate) members: bool,
    /// Id of the unit of the organization tree (the tenant's root unit for the whole tenant).
    pub(crate) unit_id: Uuid,
    /// `true` (default): grants inherited from the unit's ancestors count (depth `subtree` / `tenant`), so the group
    /// is everyone the permission check at the unit lets through. `false`: only grants held at the unit itself.
    /// Only with `permission`.
    pub(crate) include_inherited: Option<bool>,
    /// `true`: grants held at units below the unit count too (with `members`: members of units below the unit).
    /// Needs `notifications.send_group` at the tenant's root.
    #[serde(default)]
    pub(crate) include_below: bool,
    /// Values for the `{name}` places of the text (display text only).
    #[serde(default)]
    #[schema(value_type = Object)]
    pub(crate) params: Value,
    /// Page opened from the notification: a path starting with `/` (preferred), or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`. Other links are rejected.
    pub(crate) link: Option<String>,
    /// `en` or `vi`; default the language of each recipient, else English.
    pub(crate) locale: Option<String>,
    /// Required: sending the same kind with the same key to the same group (same `permission` / `members`,
    /// `unit_id`, `include_inherited`, `include_below`) again queues nothing new, and a person never gets two messages
    /// of one send. The same key with another group is another send.
    #[schema(example = "order-123-waiting")]
    pub(crate) dedupe_key: String,
}

impl GroupRequest {
    /// Thành thông báo, kèm lỗi chọn nhóm mà chỉ thân yêu cầu thấy được (thiếu cả `permission` lẫn `members`,
    /// `include_inherited` với `members`). Service báo chúng cùng mọi lỗi khác trong MỘT lần 422, sau khi kiểm quyền
    /// (`NotificationsService::send_group`); "có cả hai" do service tự thấy trên `HolderGroup`.
    pub(crate) fn into_notification(self) -> (Notification, Vec<FieldError>) {
        let mut problems = Vec::new();
        if self.members {
            if self.include_inherited.is_some() {
                problems.push(FieldError::new(
                    "include_inherited",
                    "invalid",
                    "applies only to a group chosen by `permission`; leave it out with `members`",
                ));
            }
        } else if self.permission.is_none() {
            problems.push(FieldError::new(
                "permission",
                "required",
                "is required unless `members` is true (send to every member of the unit)",
            ));
        }
        let mut group = match self.permission {
            Some(permission) if !self.members => HolderGroup::new(permission, self.unit_id),
            permission => {
                let mut group = HolderGroup::members(self.unit_id);
                // Thiếu cả hai: không phải nhóm thành viên (đã báo `required` ở trên).
                group.members = self.members;
                group.permission = permission.unwrap_or_default();
                group
            }
        };
        if self.include_inherited == Some(false) {
            group = group.not_inherited();
        }
        if self.include_below {
            group = group.including_below();
        }
        let notification = Notification {
            kind: self.kind,
            recipient: Recipient::Holders(group),
            params: self.params,
            link: self.link,
            locale: self.locale,
            dedupe_key: self.dedupe_key,
            reason: None,
        };
        (notification, problems)
    }
}

/// A queued group notification. Neither the people nor their number are returned (the group counts grants inherited
/// from units above, which may be outside the caller's scope); with `notifications.messages.read`, find the messages in
/// the send log by `kind`.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationGroupQueued)]
pub(crate) struct GroupQueued {
    /// `false`: a send of this kind with this `dedupe_key` to this same group was queued before, so nothing new was
    /// queued.
    pub(crate) queued: bool,
}

/// Send a notification to everyone who holds a permission at a unit, or to every member of a unit.
///
/// Requires `notifications.send`, and `notifications.send_group` at the unit (with `include_below`, at the tenant's
/// root). The people are looked up and sent to in the background, page by page; each one gets the message on the
/// kind's channels under their own preferences, quiet hours and consent, as if sent to their `user_id`. Neither the
/// people nor their number are returned. Service accounts are never included.
#[endpoint(
    post,
    path = "/messages/group",
    permission = "notifications.send_group",
    operation_id = "send_group_notification",
    request_body = GroupRequest,
    responses(
        (status = 202, description = "Queued, or already queued before (`queued: false`).", body = Data<GroupQueued>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `notifications.send` or `notifications.send_group` (`permission_denied`), or `notifications.send_group` not held at that unit, or not at the root with `include_below` (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "With `include_below`: no such unit in the tenant (`org_not_found`). Without it, a unit outside the caller's scope, including one that does not exist, is 403 `org_out_of_scope`.", body = Problem),
        (status = 422, description = "Unknown kind (`notifications.kind_unknown`), a kind the server sends by itself (`automatic` on `kind`), an unknown permission (`unknown` on `permission`), neither or both of `permission` and `members` (`required` / `invalid` on `permission`), `include_inherited` with `members` (`invalid` on `include_inherited`), more people than `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` (`notifications.group_too_large`), no module on the server lists permission holders (`notifications.group_unavailable`), or an invalid value (every problem in `errors`).", body = Problem),
    )
)]
async fn send_group_notification(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<GroupRequest>,
) -> Result<Accepted<GroupQueued>, Error> {
    let (notification, problems) = input.into_notification();
    let queued = service.send_group(&tenant, &principal, notification, problems).await?;
    Ok(Accepted(GroupQueued { queued }))
}
