//! Route REST của hộp thư trong ứng dụng (dưới `/api/v1/notifications/me/inbox`): danh sách có bộ lọc, số chưa
//! đọc, đánh dấu đã đọc / xong / lưu. Bộ lọc đã lưu là saved view của kernel (`/api/v1/me/views`). Mọi route chỉ
//! cần đăng nhập và chỉ chạm tin của người gọi.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{Category, Reason};
use crate::entity::Inbox;
use crate::inbox::{InboxChange, InboxState, InboxView};
use crate::service::NotificationsService;

pub(crate) fn routes(service: Arc<NotificationsService>) -> Routes {
    routes![my_inbox, unread_count, mark_read, mark_all_read, update_item,].with_state(service)
}

/// A notification in your in-app inbox.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationInboxItem)]
pub(crate) struct InboxItem {
    id: Uuid,
    kind: String,
    category: String,
    /// Why you received it: `security`, `activity` (something you did or asked for), `assigned`, `mentioned`,
    /// `subscribed`, `role` (because of your role) or `manual` (sent by hand).
    reason: String,
    title: String,
    body: String,
    link: Option<String>,
    /// When you read it; `null`: unread.
    read_at: Option<Timestamp>,
    /// `true`: you marked it done; it left the main inbox and is deleted 90 days later unless saved.
    done: bool,
    /// When you marked it done.
    done_at: Option<Timestamp>,
    /// `true`: you saved it; it is kept until you unsave it.
    saved: bool,
    created_at: Timestamp,
}

impl From<Inbox> for InboxItem {
    fn from(row: Inbox) -> Self {
        InboxItem {
            id: row.id,
            kind: row.kind,
            category: row.category,
            reason: row.reason,
            title: row.title,
            body: row.body,
            link: row.link,
            read_at: row.read_at,
            done: row.done,
            done_at: row.done_at,
            saved: row.saved,
            created_at: row.created_at,
        }
    }
}

/// Inbox filter.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct InboxQuery {
    /// `inbox` (default: not done), `done`, `saved` or `all`.
    #[param(value_type = Option<InboxState>, inline)]
    state: Option<String>,
    /// `true`: only unread notifications.
    #[serde(default)]
    unread: bool,
    /// Only this kind, e.g. `orders.order_shipped`.
    kind: Option<String>,
    /// Only this category: `security` or `transactional`.
    #[param(value_type = Option<Category>, inline)]
    category: Option<String>,
    /// Only this reason: `security`, `activity`, `assigned`, `mentioned`, `subscribed`, `role` or `manual`.
    #[param(value_type = Option<Reason>, inline)]
    reason: Option<String>,
}

impl InboxQuery {
    fn view(self) -> InboxView {
        InboxView {
            state: self.state,
            unread: self.unread,
            kind: self.kind,
            category: self.category,
            reason: self.reason,
        }
    }
}

/// List your in-app notifications.
///
/// Any signed-in user; newest first. Without `state`, notifications you marked done are left out. Save a
/// filter with `POST /api/v1/me/views` (resource `notifications.list_my_notifications`).
#[endpoint(
    get,
    path = "/me/inbox",
    signed_in,
    operation_id = "list_my_notifications",
    params(InboxQuery, PageQuery),
    responses(
        (status = 200, description = "One page of your notifications.", body = Page<InboxItem>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid; every problem in `errors`.", body = Problem),
    )
)]
async fn my_inbox(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<InboxQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<InboxItem>, Error> {
    let page = PageRequest::try_from(page)?;
    let found = service.inbox(&tenant, &principal, &filter.view(), &page).await?;
    Ok(found.map(InboxItem::from))
}

/// How many notifications you have not read.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationUnreadCount)]
pub(crate) struct UnreadCount {
    unread: u64,
}

/// Count your unread notifications.
///
/// Any signed-in user. Cheap enough to poll for a badge. Notifications marked done are not counted.
#[endpoint(
    get,
    path = "/me/inbox/unread-count",
    signed_in,
    operation_id = "count_my_unread_notifications",
    responses(
        (status = 200, description = "The count.", body = Data<UnreadCount>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn unread_count(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<UnreadCount>, Error> {
    Ok(Data { data: UnreadCount { unread: service.unread_count(&tenant, &principal).await? } })
}

/// Mark one of your notifications as read.
///
/// Any signed-in user. Calling again changes nothing.
#[endpoint(
    post,
    path = "/me/inbox/{id}/read",
    signed_in,
    operation_id = "mark_my_notification_read",
    params(("id" = Uuid, Path, description = "Id of the notification.")),
    responses(
        (status = 200, description = "The notification, read.", body = Data<InboxItem>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "Not in your inbox; code `notifications.inbox_not_found`.", body = Problem),
    )
)]
async fn mark_read(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<InboxItem>, Error> {
    Ok(Data { data: service.mark_read(&tenant, &principal, id).await?.into() })
}

/// How many notifications were marked read.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationReadAll)]
pub(crate) struct ReadAll {
    updated: u64,
}

/// Mark all your notifications as read.
///
/// Any signed-in user.
#[endpoint(
    post,
    path = "/me/inbox/read-all",
    signed_in,
    operation_id = "mark_all_my_notifications_read",
    responses(
        (status = 200, description = "How many were unread.", body = Data<ReadAll>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn mark_all_read(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<ReadAll>, Error> {
    Ok(Data { data: ReadAll { updated: service.mark_all_read(&tenant, &principal).await? } })
}

/// New state of one of your notifications (send at least one field).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationInboxItemUpdate)]
pub(crate) struct ItemUpdate {
    /// `true`: done (also marks it read; it leaves the main inbox and is deleted 90 days later unless
    /// saved). `false`: back to the main inbox.
    done: Option<bool>,
    /// `true`: keep it until you unsave it. `false`: unsave.
    saved: Option<bool>,
    /// `true`: read. `false`: unread again (ignored when `done` is `true`, which also marks it read).
    read: Option<bool>,
}

/// Mark one of your notifications done, saved, read or unread.
///
/// Any signed-in user, for their own notifications. Sending the same state again changes nothing.
#[endpoint(
    patch,
    path = "/me/inbox/{id}",
    signed_in,
    operation_id = "update_my_notification",
    params(("id" = Uuid, Path, description = "Id of the notification.")),
    request_body = ItemUpdate,
    responses(
        (status = 200, description = "The notification with its new state.", body = Data<InboxItem>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "Not in your inbox; code `notifications.inbox_not_found`.", body = Problem),
        (status = 422, description = "None of `done`, `saved` or `read` was sent; see `errors`.", body = Problem),
    )
)]
async fn update_item(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ItemUpdate>,
) -> Result<Data<InboxItem>, Error> {
    let change = InboxChange { done: input.done, saved: input.saved, read: input.read };
    let row = service.update_inbox_item(&tenant, &principal, id, change).await?;
    Ok(Data { data: row.into() })
}
