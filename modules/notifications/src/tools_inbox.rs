//! Tool MCP của hộp thư trong ứng dụng: cùng service, cùng tham số và cùng giới hạn với REST
//! (`/me/inbox…`): mỗi tool truyền `principal` vào service, chỉ chạm tin của người gọi.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http_inbox::InboxItem;
use crate::inbox::InboxView;
use crate::service::NotificationsService;

/// Which inbox page.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InboxInput {
    /// `inbox` (default: not done), `done`, `saved` or `all`.
    state: Option<String>,
    /// `true`: only unread notifications.
    #[serde(default)]
    unread: bool,
    /// Only this kind, e.g. `orders.order_shipped`.
    kind: Option<String>,
    /// `security`, `transactional` or `marketing`.
    category: Option<String>,
    /// `security`, `activity`, `assigned`, `mentioned`, `subscribed`, `role` or `manual`.
    reason: Option<String>,
    /// Maximum number of notifications, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Which notification to mark read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadInput {
    /// Id of one notification of your inbox; omit to mark all as read.
    id: Option<Uuid>,
}

/// What was marked read.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Marked {
    /// Number of notifications marked read.
    updated: u64,
}

/// New state of one of your notifications.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateInput {
    /// Id of one notification of your inbox.
    id: Uuid,
    /// `true`: done (also read; deleted 90 days later unless saved). `false`: back to the main inbox.
    done: Option<bool>,
    /// `true`: keep it. `false`: unsave.
    saved: Option<bool>,
}

pub(crate) fn all(service: &Arc<NotificationsService>) -> Vec<Tool> {
    let (inbox, read, update) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_my_inbox",
            "List your in-app notifications, newest first, with why you received each (`reason`). \
             By default notifications you marked done are left out; filter by `state`, `unread`, \
             `kind`, `category` or `reason`.",
            move |tenant: TenantContext, principal: Principal, input: InboxInput| {
                let service = inbox.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let view = InboxView {
                        state: input.state,
                        unread: input.unread,
                        kind: input.kind,
                        category: input.category,
                        reason: input.reason,
                    };
                    let found = service.inbox(&tenant, &principal, &view, &page).await?;
                    Ok::<Page<InboxItem>, Error>(found.map(InboxItem::from))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "mark_inbox_read",
            "Mark one of your in-app notifications as read, or all of them when `id` is omitted.",
            move |tenant: TenantContext, principal: Principal, input: ReadInput| {
                let service = read.clone();
                async move {
                    let updated = match input.id {
                        Some(id) => {
                            service.mark_read(&tenant, &principal, id).await?;
                            1
                        }
                        None => service.mark_all_read(&tenant, &principal).await?,
                    };
                    Ok::<Marked, Error>(Marked { updated })
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
        Tool::new(
            "update_inbox_item",
            "Mark one of your in-app notifications done (or back to the inbox) and/or saved. \
             Send `done`, `saved` or both.",
            move |tenant: TenantContext, principal: Principal, input: UpdateInput| {
                let service = update.clone();
                async move {
                    let row = service
                        .update_inbox_item(&tenant, &principal, input.id, input.done, input.saved)
                        .await?;
                    Ok::<InboxItem, Error>(row.into())
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
    ]
}
