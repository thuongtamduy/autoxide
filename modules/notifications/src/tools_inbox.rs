//! Tool MCP của hộp thư trong ứng dụng và giờ yên lặng / gom tin: cùng service, cùng tham số và cùng giới hạn
//! với REST (`/me/inbox…`, `/me/delivery-settings`): mỗi tool truyền `principal` vào service, chỉ chạm dữ liệu
//! của người gọi.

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
use crate::http_schedule::DeliverySettings;
use crate::inbox::{InboxChange, InboxView};
use crate::schedule::ScheduleInput;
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
    /// `security` or `transactional`.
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
    /// `true`: read. `false`: unread again (ignored when `done` is `true`).
    read: Option<bool>,
}

/// Your new delivery settings (they replace the old ones).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsInput {
    /// Start of your quiet hours, `HH:MM`; send together with `quiet_end`, or neither.
    quiet_start: Option<String>,
    /// End of your quiet hours, `HH:MM`.
    quiet_end: Option<String>,
    /// IANA time zone, e.g. `Asia/Ho_Chi_Minh`; omit for your account's.
    time_zone: Option<String>,
    /// `off` (default), `hourly` or `daily`.
    digest: Option<String>,
}

/// No input.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoInput {}

pub(crate) fn all(service: &Arc<NotificationsService>) -> Vec<Tool> {
    let (inbox, read, update) = (service.clone(), service.clone(), service.clone());
    let (get_settings, set_settings) = (service.clone(), service.clone());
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
            "Mark one of your in-app notifications done (or back to the inbox), saved, read or \
             unread. Send at least one of `done`, `saved` or `read`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateInput| {
                let service = update.clone();
                async move {
                    let change =
                        InboxChange { done: input.done, saved: input.saved, read: input.read };
                    let row = service.update_inbox_item(&tenant, &principal, input.id, change).await?;
                    Ok::<InboxItem, Error>(row.into())
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
        Tool::new(
            "get_my_delivery_settings",
            "Show your quiet hours (transactional SMS and push wait until they end) and email digest \
             (`off`, `hourly`, `daily`).",
            move |tenant: TenantContext, principal: Principal, _input: NoInput| {
                let service = get_settings.clone();
                async move {
                    let (row, stored) = service.my_delivery_setting(&tenant, &principal).await?;
                    Ok::<DeliverySettings, Error>(DeliverySettings::of(row, stored))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "set_my_delivery_settings",
            "Replace your quiet hours (`quiet_start` and `quiet_end` as `HH:MM`, or neither), their \
             `time_zone` (IANA; omit for your account's) and email `digest` (`off`, `hourly`, `daily`). \
             Security notifications are never held.",
            move |tenant: TenantContext, principal: Principal, input: SettingsInput| {
                let service = set_settings.clone();
                async move {
                    let row = service
                        .set_my_delivery_setting(&tenant, &principal, ScheduleInput {
                            quiet_start: input.quiet_start,
                            quiet_end: input.quiet_end,
                            time_zone: input.time_zone,
                            digest: input.digest,
                        })
                        .await?;
                    Ok::<DeliverySettings, Error>(DeliverySettings::of(row, true))
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
    ]
}
