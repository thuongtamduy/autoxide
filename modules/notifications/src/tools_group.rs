//! Tool MCP gửi theo nhóm: cùng service, cùng permission, cùng đầu vào với REST `POST /messages/group`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;

use crate::http_group::{GroupQueued, GroupRequest};
use crate::permissions::{SEND, SEND_GROUP};
use crate::service::NotificationsService;

pub(crate) fn all(service: &Arc<NotificationsService>) -> Vec<Tool> {
    let send = service.clone();
    vec![
        Tool::new(
            "send_group_notification",
            "Send a notification of a declared kind to everyone who holds `permission` at the unit `unit_id` \
             (`include_inherited`, default true: grants from the unit's ancestors count), or, with `members: true` \
             and no `permission`, to every member of the unit (accounts given a role there). `include_below`: units \
             below count too, needs `notifications.send_group` at the tenant's root. Needs `notifications.send` and \
             `notifications.send_group` at that unit. Sent in the background; returns only whether it was queued, never who \
             or how many (find the messages with `list_messages` by `kind`). Always pass a `dedupe_key`: retrying with it (same kind) sends nothing new.",
            move |tenant: TenantContext, principal: Principal, input: GroupRequest| {
                let service = send.clone();
                async move {
                    let (notification, problems) = input.into_notification();
                    let queued =
                        service.send_group(&tenant, &principal, notification, problems).await?;
                    Ok::<GroupQueued, Error>(GroupQueued { queued })
                }
            },
        )
        .open_world()
        .requires(SEND_GROUP)
        .also_requires(SEND),
    ]
}
