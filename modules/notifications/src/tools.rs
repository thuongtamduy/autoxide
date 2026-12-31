//! Tool MCP của `notifications`: cùng service, cùng permission với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::api::Notification;
use crate::custom::Source;
use crate::http_admin::{MessageResponse, RecipientRequest};
use crate::http_me::{DeviceTokenResponse, KindResponse, kind_page};
use crate::http_templates::{
    DraftRequest, DraftResponse, PreviewResponse, SchemaResponse, describe_schema, parse_source,
};
use crate::mail_extras::MailExtrasRequest;
use crate::manual_email::EmailRequest;
use crate::messages::MessageFilter;
use crate::permissions::{MESSAGES_READ, SEND, TEMPLATES_MANAGE, TEMPLATES_READ};
use crate::service::NotificationsService;

/// A notification to send (flat fields: give exactly one recipient).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SendInput {
    /// Key of a declared kind (see `list_kinds`).
    kind: String,
    /// A user of the tenant.
    user_id: Option<Uuid>,
    /// An email address.
    email: Option<String>,
    /// A phone number, e.g. `+84912345678`.
    phone: Option<String>,
    /// `true`: every active admin of the tenant.
    #[serde(default)]
    tenant_admins: bool,
    /// Values for the `{name}` places of the text.
    #[serde(default)]
    #[schema(value_type = Object)]
    params: Value,
    /// Page opened from the notification: a path starting with `/`, or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`.
    link: Option<String>,
    /// `en` or `vi`.
    locale: Option<String>,
    /// Required, unique within the kind and recipient: retrying with the same kind, recipient and key sends nothing new.
    dedupe_key: String,
}

/// A notification sent by email only, with copies and attachments (flat fields: give `user_id` or `email`).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SendEmailInput {
    /// Key of a declared kind that has the `email` channel (see `list_kinds`).
    kind: String,
    /// A user of the tenant.
    user_id: Option<Uuid>,
    /// An email address.
    email: Option<String>,
    /// Copy recipients (email addresses), shown to every recipient.
    #[serde(default)]
    cc: Vec<String>,
    /// Blind copy recipients (email addresses), never shown to anyone.
    #[serde(default)]
    bcc: Vec<String>,
    /// Ids of files (module `files`) to attach; you must be able to view each of them.
    #[serde(default)]
    attachments: Vec<Uuid>,
    /// Values for the `{name}` places of the text.
    #[serde(default)]
    #[schema(value_type = Object)]
    params: Value,
    /// Page opened from the notification: a path starting with `/`, or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`.
    link: Option<String>,
    /// `en` or `vi`.
    locale: Option<String>,
    /// Required, unique within the kind and recipient: retrying with the same kind, recipient and key sends nothing new.
    dedupe_key: String,
}

/// One page of a list (same parameters as REST).
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationsPageInput)]
pub(crate) struct ListPage {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` or `desc`; the default is the list's own (newest first for devices and versions, by key for kinds and
    /// preferences).
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

impl ListPage {
    pub(crate) fn new(
        limit: Option<u32>,
        cursor: Option<String>,
        order: Option<String>,
        count: Option<bool>,
    ) -> Self {
        ListPage { limit, cursor, order, count }
    }

    /// Trang theo id, mới trước mặc định — cùng kiểu tham số với REST `PageQuery`.
    pub(crate) fn newest_first(self) -> Result<PageRequest, Error> {
        PageInput::new(self.limit, self.cursor, self.order)
            .with_count(self.count.unwrap_or(false))
            .page()
    }

    /// Trang theo khoá tự nhiên (tăng dần mặc định) — cùng kiểu tham số với REST `NaturalOrderPageQuery`.
    pub(crate) fn natural(self) -> Result<PageRequest, Error> {
        let paging = autoxide_kernel::pagination::NaturalOrderPageQuery::new(
            self.limit.map(|limit| limit.to_string()),
            self.cursor,
            self.order,
        )
        .with_count(self.count.unwrap_or(false));
        PageRequest::try_from(paging)
    }
}

/// Which messages.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessagesInput {
    /// Only messages of this kind (the template kind).
    kind: Option<String>,
    /// `queued`, `batched`, `sent`, `failed`, `skipped` or `canceled`.
    status: Option<String>,
    /// e.g. `email`.
    channel: Option<String>,
    /// Id of the user.
    user_id: Option<Uuid>,
    /// Maximum number of messages, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Which message to send again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetryInput {
    /// Id of a `failed` message of the send log.
    id: Uuid,
}

/// Which template (kind, channel, language).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SchemaInput {
    /// Key of a declared kind (see `list_kinds`).
    kind: String,
}

/// A template to preview.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreviewInput {
    /// Kind of the template, e.g. `order_paid`.
    kind: String,
    /// One channel of the kind, e.g. `email`.
    channel: String,
    /// `en` or `vi`.
    locale: String,
    /// `draft` (default), `published` or `version`.
    source: Option<String>,
    /// With `source = version`.
    version: Option<i32>,
    /// Values to render with (only variables of the kind); omitted → the sample data.
    #[schema(value_type = Option<Object>)]
    data: Option<Value>,
}

/// A template draft to save.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftInput {
    /// Kind of the template, e.g. `order_paid`.
    kind: String,
    /// Channel the template is for: `email`, `sms` or `push`.
    channel: String,
    /// `en` or `vi`.
    locale: String,
    /// Email subject, push and inbox title.
    #[serde(default)]
    subject: String,
    /// Plain text (email text part, inbox).
    #[serde(default)]
    body_text: String,
    /// HTML of the email body (`email` only).
    body_html: Option<String>,
    /// SMS and push text.
    #[serde(default)]
    short: String,
}

pub(crate) fn all(service: &Arc<NotificationsService>) -> Vec<Tool> {
    let (kinds, send, messages) = (service.clone(), service.clone(), service.clone());
    let (schema, preview, draft) = (service.clone(), service.clone(), service.clone());
    let (devices, retry, email) = (service.clone(), service.clone(), service.clone());
    let mut tools = vec![
        Tool::new(
            "list_my_devices",
            "List your mobile devices registered for push notifications (platform, app, last use); \
             tokens are never shown. Newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListPage| {
                let service = devices.clone();
                async move {
                    // Cùng kiểu tham số trang với REST (`PageQuery`, mới trước).
                    let page = input.newest_first()?;
                    let rows = service.my_device_tokens(&tenant, &principal, &page).await?;
                    Ok::<Page<DeviceTokenResponse>, Error>(rows.map(DeviceTokenResponse::from))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_template_schema",
            "Show the variables a notification template of a kind may use (`{{ path }}`), which are \
             required, and sample data.",
            move |_tenant: TenantContext, _principal: Principal, input: SchemaInput| {
                let service = schema.clone();
                async move { describe_schema(&service, &input.kind) as Result<SchemaResponse, Error> }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "preview_template",
            "Render a notification template (the draft by default, or the published or an older \
             version) with the sample data of the kind or your `data`. Nothing is sent.",
            move |tenant: TenantContext, principal: Principal, input: PreviewInput| {
                let service = preview.clone();
                async move {
                    crate::custom::require_read(&principal)?;
                    let source: Source = parse_source(input.source.as_deref(), input.version)?;
                    let target = (input.kind.as_str(), input.channel.as_str(), input.locale.as_str());
                    let rendered =
                        service.preview_template(&tenant, &principal, target, source, input.data).await?;
                    Ok::<PreviewResponse, Error>(rendered.into())
                }
            },
        )
        .requires(TEMPLATES_READ)
        .or_requires(TEMPLATES_MANAGE)
        .read_only(),
        Tool::new(
            "update_template_draft",
            "Save the draft of a notification template (template engine syntax: `{{ name }}`, \
             `{% if %}`, `{% for %}`). Checked against the variables of the kind; every problem is \
             reported at once. A draft is not used until a person publishes it over REST.",
            move |tenant: TenantContext, principal: Principal, input: DraftInput| {
                let service = draft.clone();
                async move {
                    let target = (input.kind.as_str(), input.channel.as_str(), input.locale.as_str());
                    let row = service.put_draft(&tenant, &principal, target, DraftRequest {
                        subject: input.subject,
                        body_text: input.body_text,
                        body_html: input.body_html,
                        short: input.short,
                    }.into()).await?;
                    Ok::<DraftResponse, Error>(row.into())
                }
            },
        )
        .idempotent()
        .requires(TEMPLATES_MANAGE),
        Tool::new(
            "list_kinds",
            "List the notification kinds declared by modules: key, category (`security`, \
             `transactional`) and channels, by key. Follow `pagination.next_cursor` for more.",
            move |_tenant: TenantContext, _principal: Principal, input: ListPage| {
                let service = kinds.clone();
                async move {
                    // Cùng kiểu tham số trang với REST (`NaturalOrderPageQuery`, theo khoá).
                    let page = input.natural()?;
                    kind_page(&service, &page) as Result<Page<KindResponse>, Error>
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "send_notification",
            "Send a notification of a declared kind to one recipient (user, email, phone or every \
             admin). A raw `email` or `phone` also needs `notifications.send_external`. Always pass a \
             `dedupe_key`: retrying with it (same kind and recipient) sends nothing new. With \
             `tenant_admins` the answer is always empty (it never tells how many admins there are); find \
             those messages with `list_messages` by `kind`.",
            move |tenant: TenantContext, principal: Principal, input: SendInput| {
                let service = send.clone();
                async move {
                    principal.require(&SEND)?;
                    let recipient = RecipientRequest {
                        user_id: input.user_id,
                        email: input.email,
                        phone: input.phone,
                        tenant_admins: input.tenant_admins,
                    }
                    .into_recipient()?;
                    let notification = Notification {
                        kind: input.kind,
                        recipient,
                        params: input.params,
                        link: input.link,
                        locale: input.locale,
                        dedupe_key: input.dedupe_key,
                        reason: None,
                    };
                    service.send_manual(&tenant, &principal, notification).await
                }
            },
        )
        .open_world()
        .requires(SEND),
        Tool::new(
            "send_notification_email",
            "Send a notification of a declared kind by email only, to one user or address, with `cc`, \
             `bcc` and attached files (ids of the `files` module that you can view; an image is sent without its metadata, \
             and refused on `attachments[i]` when that cannot be removed). Always pass a \
             `dedupe_key` (unique within the kind and recipient). A raw `email`, `cc` or `bcc` also needs `notifications.send_external`. A kind that needs the recipient's consent takes no `cc` or `bcc` \
             (error `consent_required` on those fields). An AI agent is refused here: ask for a person's approval with \
             `POST /api/v1/notifications/messages/email`.",
            move |tenant: TenantContext, principal: Principal, input: SendEmailInput| {
                let service = email.clone();
                async move {
                    let request = EmailRequest {
                        kind: input.kind,
                        recipient: RecipientRequest {
                            user_id: input.user_id,
                            email: input.email,
                            ..RecipientRequest::default()
                        },
                        extras: MailExtrasRequest {
                            cc: input.cc,
                            bcc: input.bcc,
                            attachments: input.attachments,
                        },
                        params: input.params,
                        link: input.link,
                        locale: input.locale,
                        dedupe_key: input.dedupe_key,
                    };
                    service.send_email_manual(&tenant, &principal, request).await
                }
            },
        )
        .open_world()
        .requires(SEND)
        // Như endpoint REST: email (có thể kèm file) đi ra địa chỉ ngoài hệ thống.
        .requires_approval_for_agent(),
        Tool::new(
            "list_messages",
            "List the send log of notifications (one row per channel), newest first, with status and \
             skip reason. Shows addresses of recipients.",
            move |tenant: TenantContext, principal: Principal, input: MessagesInput| {
                let service = messages.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let filter = MessageFilter {
                        kind: input.kind,
                        status: input.status,
                        channel: input.channel,
                        user_id: input.user_id,
                    };
                    let found = service.list_messages(&tenant, &principal, filter, &page).await?;
                    Ok::<Page<MessageResponse>, Error>(found.map(MessageResponse::from))
                }
            },
        )
        .requires(MESSAGES_READ)
        .read_only(),
        Tool::new(
            "retry_message",
            "Send a `failed` message of the send log again (e.g. after the provider account was \
             fixed). A message still waiting is returned unchanged; a sent, skipped or canceled one \
             cannot be sent again (`notifications.message_not_retryable`). A message sent by hand of a \
             kind only the server sends is refused (422, error `automatic` on `kind`). Needs \
             `notifications.messages.read` as well (the answer is the send log row). A manual message \
             to a raw address or with `cc` / `bcc` also needs `notifications.send_external`.",
            move |tenant: TenantContext, principal: Principal, input: RetryInput| {
                let service = retry.clone();
                async move {
                    let row = service.retry_message(&tenant, &principal, input.id).await?;
                    Ok::<MessageResponse, Error>(row.into())
                }
            },
        )
        .idempotent()
        .open_world()
        .requires(SEND)
        .also_requires(MESSAGES_READ),
    ];
    tools.extend(crate::tools_inbox::all(service));
    tools.extend(crate::tools_me::all(service));
    tools.extend(crate::tools_admin::all(service));
    tools.extend(crate::tools_group::all(service));
    tools
}
