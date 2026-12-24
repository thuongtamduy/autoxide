//! Tool MCP cho quản trị: một tin của nhật ký gửi, thông báo của nền tảng, bản nháp / phiên bản / gửi thử mẫu, thương
//! hiệu của mail. Cùng service, cùng permission và cùng tham số trang với REST. Xuất bản, gỡ xuất bản và quay lại phiên
//! bản mẫu cố ý chỉ có ở REST (chủ dự án chốt: người duyệt nội dung mẫu trước khi khách nhận).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::custom::require_read;
use crate::http_admin::{MessageResponse, PlatformNoticeRequest, PlatformNoticeResponse};
use crate::http_templates::{
    BrandingRequest, BrandingResponse, DraftResponse, TestSendResponse, VersionResponse,
    describe_version, parse_source,
};
use crate::permissions::{MESSAGES_READ, PLATFORM_NOTICES_SEND, TEMPLATES_MANAGE, TEMPLATES_READ};
use crate::service::NotificationsService;
use crate::tools::ListPage;

/// Which message of the send log.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsMessageInput)]
pub(crate) struct MessageInput {
    /// Id of the message.
    id: Uuid,
}

/// Which template: kind, channel and language.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsTemplateInput)]
pub(crate) struct TemplateInput {
    /// Key of the kind, e.g. `orders.order_shipped`.
    kind: String,
    /// One channel of the kind, e.g. `email`.
    channel: String,
    /// `en` or `vi`.
    locale: String,
}

/// Which draft to throw away.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsDeleteDraftInput)]
pub(crate) struct DeleteDraftInput {
    /// Key of the kind, e.g. `orders.order_shipped`.
    kind: String,
    /// One channel of the kind, e.g. `email`.
    channel: String,
    /// `en` or `vi`.
    locale: String,
    /// The `version` of the draft you read. When given, the draft is thrown away only if nobody saved it since (error
    /// `precondition_failed`).
    version: Option<String>,
}

/// Which template, and one page of its published versions.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsVersionsInput)]
pub(crate) struct VersionsInput {
    /// Key of the kind, e.g. `orders.order_shipped`.
    kind: String,
    /// One channel of the kind, e.g. `email`.
    channel: String,
    /// `en` or `vi`.
    locale: String,
    /// Maximum number of versions, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` or `desc` (default: newest first).
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// Which template to send to yourself as a test.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsTestSendInput)]
pub(crate) struct TestSendInput {
    /// Key of the kind, e.g. `orders.order_shipped`.
    kind: String,
    /// `email` (your verified email) or `in_app` (your inbox).
    channel: String,
    /// `en` or `vi`.
    locale: String,
    /// `draft` (default), `published` or `version`.
    source: Option<String>,
    /// With `source = version`.
    version: Option<i32>,
}

/// The draft that was thrown away.
#[derive(Debug, Serialize, Schema)]
#[schema(as = NotificationsDraftDeleted)]
pub(crate) struct DraftDeleted {
    /// `true`: the draft is gone; the published version, if any, stays in use.
    deleted: bool,
}

pub(crate) fn all(service: &Arc<NotificationsService>) -> Vec<Tool> {
    let (message, notice) = (service.clone(), service.clone());
    let (draft, delete_draft, versions, test_send) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let (branding, set_branding) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_notification_message",
            "Get one message of the send log (channel, status, skip reason, error code, address of the \
             recipient). Error `notifications.message_not_found` when there is none.",
            move |tenant: TenantContext, principal: Principal, input: MessageInput| {
                let service = message.clone();
                async move {
                    let row = service.get_message(&tenant, &principal, input.id).await?;
                    Ok::<MessageResponse, Error>(row.into())
                }
            },
        )
        .requires(MESSAGES_READ)
        .read_only(),
        Tool::new(
            "send_platform_notice",
            "Platform staff only (an account of the platform tenant): queue a notice to the admins of \
             every tenant, in-app and by email. `category` `transactional` (admins may turn it off) or \
             `security` (always delivered), `title`, `body`, optional `link` (a path starting with `/`, or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`; other links are rejected). Goes in the background; \
             running again never sends twice to the same person.",
            move |_tenant: TenantContext, principal: Principal, input: PlatformNoticeRequest| {
                let service = notice.clone();
                async move {
                    let notice_id =
                        service.queue_platform_notice(&principal, input.into_notice()).await?;
                    Ok::<PlatformNoticeResponse, Error>(PlatformNoticeResponse { notice_id })
                }
            },
        )
        .open_world()
        .requires(PLATFORM_NOTICES_SEND),
        Tool::new(
            "get_notification_template_draft",
            "Show the draft of a notification template (kind, channel, language). Error \
             `notifications.template_draft_not_found` when there is no draft.",
            move |tenant: TenantContext, principal: Principal, input: TemplateInput| {
                let service = draft.clone();
                async move {
                    let target = (input.kind.as_str(), input.channel.as_str(), input.locale.as_str());
                    let row = service.get_draft(&tenant, &principal, target).await?;
                    Ok::<DraftResponse, Error>(row.into())
                }
            },
        )
        .requires(TEMPLATES_READ)
        .or_requires(TEMPLATES_MANAGE)
        .read_only(),
        Tool::new(
            "delete_notification_template_draft",
            "Throw the draft of a notification template away; the published version, if any, stays in \
             use. An AI agent is refused here: ask for a person's approval with `DELETE \
             /api/v1/notifications/templates/{kind}/{channel}/{locale}/draft`.",
            move |tenant: TenantContext, principal: Principal, input: DeleteDraftInput| {
                let service = delete_draft.clone();
                async move {
                    let target = (input.kind.as_str(), input.channel.as_str(), input.locale.as_str());
                    // Cùng kiểm phiên bản như `If-Match` của REST (`version` thiếu = không kiểm).
                    let expected = match &input.version {
                        Some(version) => IfMatch::from_value(version).expected()?,
                        None => None,
                    };
                    service.delete_draft(&tenant, &principal, target, expected).await?;
                    Ok::<DraftDeleted, Error>(DraftDeleted { deleted: true })
                }
            },
        )
        .destructive()
        .requires(TEMPLATES_MANAGE)
        // Như endpoint REST: bản nháp bỏ đi không lấy lại được.
        .requires_approval_for_agent(),
        Tool::new(
            "list_notification_template_versions",
            "List the published versions of a notification template, newest first (the last 20 are \
             kept); `live` marks the one in use. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: VersionsInput| {
                let service = versions.clone();
                async move {
                    // Kiểm quyền trước khi đọc tham số trang, như REST.
                    require_read(&principal)?;
                    let page = ListPage::new(input.limit, input.cursor, input.order, input.count)
                        .newest_first()?;
                    let target = (input.kind.as_str(), input.channel.as_str(), input.locale.as_str());
                    let found = service.list_versions(&tenant, &principal, target, &page).await?;
                    let live = found.live;
                    Ok::<Page<VersionResponse>, Error>(
                        found.items.map(|row| describe_version(row, live)),
                    )
                }
            },
        )
        .requires(TEMPLATES_READ)
        .or_requires(TEMPLATES_MANAGE)
        .read_only(),
        Tool::new(
            "test_send_notification_template",
            "Send a notification template to yourself as a test, rendered with the sample data of the \
             kind: on `email` to your verified email, on `in_app` to your inbox — never to anyone else. \
             At most 10 tests per hour (`notifications.test_send_throttled`).",
            move |tenant: TenantContext, principal: Principal, input: TestSendInput| {
                let service = test_send.clone();
                async move {
                    principal.require(&TEMPLATES_MANAGE)?;
                    let source = parse_source(input.source.as_deref(), input.version)?;
                    let target = (input.kind.as_str(), input.channel.as_str(), input.locale.as_str());
                    let channel =
                        service.test_send_template(&tenant, &principal, target, source).await?;
                    Ok::<TestSendResponse, Error>(TestSendResponse { channel })
                }
            },
        )
        .open_world()
        .requires(TEMPLATES_MANAGE),
        Tool::new(
            "get_notification_branding",
            "Show the branding of the tenant's HTML emails (name, logo, colors, footer); defaults when \
             never set.",
            move |tenant: TenantContext, principal: Principal, _input: NoInput| {
                let service = branding.clone();
                async move {
                    let row = service.get_branding(&tenant, &principal).await?;
                    Ok::<BrandingResponse, Error>(row.into())
                }
            },
        )
        // Cùng ba permission như REST: người xem mẫu, người soạn mẫu, người sửa branding.
        .requires(TEMPLATES_READ)
        .or_requires(TEMPLATES_MANAGE)
        .or_requires(crate::permissions::BRANDING_MANAGE)
        .read_only(),
        Tool::new(
            "set_notification_branding",
            "Replace the branding of the tenant's HTML emails: `brand_name`, `logo_url` (https), \
             `primary_color` and `background_color` (`#rrggbb`), `footer_text`. Omitted fields go back \
             to the defaults; every problem is reported at once. Every email of `notifications` uses it.",
            move |tenant: TenantContext, principal: Principal, input: BrandingRequest| {
                let service = set_branding.clone();
                async move {
                    let row = service.put_branding(&tenant, &principal, input.into_input()).await?;
                    Ok::<BrandingResponse, Error>(row.into())
                }
            },
        )
        .idempotent()
        .requires(crate::permissions::BRANDING_MANAGE),
    ]
}
