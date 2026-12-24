//! Tool MCP của module `mail`. Mỗi tool: một kiểu đầu vào, permission như endpoint REST tương ứng, thân là MỘT lời
//! gọi service — không có logic riêng (luật kiến trúc 8). `record_mail_feedback` cho agent vận hành báo lại điều nhà
//! cung cấp nói (đọc hộp thư dội, bảng điều khiển của hãng) — cùng service, cùng permission với `POST /mail/feedback`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::mcp::{NoInput, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::bounces::http::{
    BounceResponse, BounceStatsResponse, FeedbackKindInput, FeedbackRequest, FeedbackResponse,
    SuppressRequest,
};
use crate::bounces::{BOUNCES_MANAGE, BOUNCES_READ, BounceFilter, Bounces};
use crate::messages::http::MailMessageResponse;
use crate::messages::{MESSAGES_READ, MessageFilter, MessageLog};
use crate::test_send::http::TestMailRequest;
use crate::test_send::{MAIL_TEST, TestMail};

/// Filters and paging of the bounce list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListBouncesInput {
    /// Only this address (any case; `Name <address>` is accepted).
    email: Option<String>,
    /// `true`: only suppressed addresses; `false`: only those still mailed.
    suppressed: Option<bool>,
    /// Maximum number of records to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

/// Filters and paging of the mail log.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListMessagesInput {
    /// Only mail with this status: `queued`, `waiting`, `sent`, `failed`, `bounced`, `complained`, `skipped` or
    /// `withdrawn`.
    status: Option<String>,
    /// Only mail queued at or after this time (RFC 3339).
    since: Option<autoxide_kernel::time::Timestamp>,
    /// Only mail queued before this time (RFC 3339).
    until: Option<autoxide_kernel::time::Timestamp>,
    /// Only mail to this address (any case; `Name <address>` is accepted).
    email: Option<String>,
    /// Maximum number of records to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

/// A mail of the log.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageId {
    /// Id of the mail.
    id: Uuid,
}

/// The test mail was queued.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TestMailQueued {
    /// Always `true`: the mail is in the queue; delivery happens in the background.
    queued: bool,
}

/// One report from a mail provider about one recipient address.
// Bản phẳng của `FeedbackRequest` (REST): tool MCP không nhận kiểu lồng (`$ref`), nên `kind` khai inline.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FeedbackInput {
    /// The recipient address.
    email: String,
    /// `hard_bounce`: the address itself was refused for good (no such mailbox or domain); do not send soft bounces.
    /// `complaint`: the recipient reported a mail as spam. No other value.
    // Schema là chuỗi (mô tả liệt kê giá trị): enum bắt buộc có mô tả thành `allOf`, tool MCP mất mô tả trường; serde
    // vẫn từ chối giá trị lạ.
    #[schema(value_type = String)]
    kind: FeedbackKindInput,
    /// The status the provider gave, e.g. `550 5.1.1`; at most 20 characters are kept.
    #[validate(length(max = 100))]
    code: Option<String>,
    /// The `Message-ID` header of the mail the report is about (`<…@…>`, brackets optional). Set: the report applies
    /// to that mail of this tenant (another tenant's is `mail.message_not_found`, nothing recorded); one naming this
    /// tenant but no mail to `email` sent under it still in the log: a complaint is recorded by address only, a hard
    /// bounce is ignored (answered as a first hard bounce). Unset: the most recent mail delivered to `email`.
    #[validate(length(max = 300))]
    message_id: Option<String>,
}

impl From<FeedbackInput> for FeedbackRequest {
    fn from(input: FeedbackInput) -> Self {
        FeedbackRequest {
            email: input.email,
            kind: input.kind,
            code: input.code,
            message_id: input.message_id,
        }
    }
}

/// A bounce record to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BounceId {
    /// Id of the bounce record.
    id: Uuid,
}

pub(crate) fn all(
    bounces: &Arc<Bounces>,
    test: &Arc<TestMail>,
    messages: &Arc<MessageLog>,
) -> Vec<Tool> {
    let (list_messages, get_message) = (messages.clone(), messages.clone());
    // Mỗi tool giữ một bản `Arc` của service (clone `Arc` chỉ tăng bộ đếm tham chiếu).
    let (list, stats, get, release, suppress, delete) = (
        bounces.clone(),
        bounces.clone(),
        bounces.clone(),
        bounces.clone(),
        bounces.clone(),
        bounces.clone(),
    );
    let test = test.clone();
    let feedback = bounces.clone();
    vec![
        Tool::new(
            "list_mail_bounces",
            "List the mail addresses of this tenant that bounced, drew a spam complaint or were suppressed, newest \
             first; filter by `email` to answer \"why does this person get no mail\". Follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListBouncesInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false));
                    let filter = BounceFilter { email: input.email, suppressed: input.suppressed };
                    let page = service.list(&tenant, &principal, &filter, &page.page()?).await?;
                    Ok::<Page<BounceResponse>, Error>(page.map(BounceResponse::from))
                }
            },
        )
        .requires(BOUNCES_READ)
        .read_only(),
        Tool::new(
            "get_mail_bounce_stats",
            "Get bounce figures of this tenant: addresses on record, suppressed, bounced and skipped in the last \
             30 days.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = stats.clone();
                async move {
                    let stats = service.stats(&tenant, &principal).await?;
                    Ok::<_, Error>(BounceStatsResponse::from(stats))
                }
            },
        )
        .requires(BOUNCES_READ)
        .read_only(),
        Tool::new(
            "get_mail_bounce",
            "Get one bounce record of this tenant.",
            move |tenant: TenantContext, principal: Principal, input: BounceId| {
                let service = get.clone();
                async move {
                    let bounce = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(BounceResponse::from(bounce))
                }
            },
        )
        .requires(BOUNCES_READ)
        .read_only(),
        Tool::new(
            "release_mail_bounce",
            "Take an address off the suppression list, so new mail to it is sent again. Use it once the address \
             works again.",
            move |tenant: TenantContext, principal: Principal, input: BounceId| {
                let service = release.clone();
                async move {
                    let bounce = service.release(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(BounceResponse::from(bounce))
                }
            },
        )
        .requires(BOUNCES_MANAGE)
        .idempotent()
        // Như endpoint REST: thư lại đi tới người có thể đã báo spam.
        .requires_approval_for_agent(),
        Tool::new(
            "suppress_mail_address",
            "Suppress a mail address by hand: new mail to it is not sent until it is released. Use it when the \
             owner of the address asks for no more mail.",
            move |tenant: TenantContext, principal: Principal, input: SuppressRequest| {
                let service = suppress.clone();
                async move {
                    let bounce = service.suppress(&tenant, &principal, &input.email).await?;
                    Ok::<_, Error>(BounceResponse::from(bounce))
                }
            },
        )
        .requires(BOUNCES_MANAGE)
        .idempotent(),
        Tool::new(
            "delete_mail_bounce",
            "Delete a bounce record (what is kept about an address); the address is no longer suppressed. It \
             cannot be restored.",
            move |tenant: TenantContext, principal: Principal, input: BounceId| {
                let service = delete.clone();
                async move {
                    service.delete(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .requires(BOUNCES_MANAGE)
        .idempotent()
        .destructive()
        // Xoá dữ liệu không lấy lại được: lời gọi của AI agent cần người duyệt, như endpoint REST.
        .requires_approval_for_agent(),
        Tool::new(
            "record_mail_feedback",
            "Record what a mail provider reported about one recipient address of this tenant: `hard_bounce` (the \
             address was refused for good; suppressed after `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` bounces at least 24 \
             hours apart) or `complaint` (reported as spam; suppressed at once). Give `message_id` (the mail's \
             `Message-ID`) when known: the report then reaches exactly that mail. Sending the same report again \
             does not suppress twice (a hard bounce resent within 24 hours is not counted toward the limit) but adds \
             to the address's report counts.",
            move |tenant: TenantContext, principal: Principal, input: FeedbackInput| {
                let service = feedback.clone();
                async move {
                    let request = FeedbackRequest::from(input);
                    let outcome = service.feedback_as(&tenant, &principal, request.into()).await?;
                    Ok::<_, Error>(FeedbackResponse::from(outcome))
                }
            },
        )
        // Không `idempotent`: mỗi lần gọi cộng số đếm (`hard_count`, `complaint_count`), client tự thử lại sẽ làm phồng.
        .requires(crate::bounces::feedback::FEEDBACK_WRITE),
        Tool::new(
            "send_test_mail",
            "Queue a fixed test mail to an address, to check that this tenant's mail is delivered. At most 10 an \
             hour per tenant.",
            move |tenant: TenantContext, principal: Principal, input: TestMailRequest| {
                let service = test.clone();
                async move {
                    service.send(&tenant, &principal, &input.to, Language::En).await?;
                    Ok::<_, Error>(TestMailQueued { queued: true })
                }
            },
        )
        .requires(MAIL_TEST)
        .open_world(),
        Tool::new(
            "list_mail_messages",
            "List this tenant's outgoing mail, newest first: masked recipient, template, status (`queued`, `waiting` \
             for the sending limit, `sent`, `failed`, `bounced`, `complained`, `skipped`, `withdrawn`) and provider \
             code — never the subject or body; mail whose sender marked its recipient private is not listed. Filter by `email` to \
             answer \"did the mail to this person go out\". Follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListMessagesInput| {
                let service = list_messages.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false));
                    let filter = MessageFilter {
                        status: input.status,
                        since: input.since,
                        until: input.until,
                        email: input.email,
                    };
                    let page = service.list(&tenant, &principal, &filter, &page.page()?).await?;
                    Ok::<Page<MailMessageResponse>, Error>(page.map(MailMessageResponse::from))
                }
            },
        )
        .requires(MESSAGES_READ)
        .read_only(),
        Tool::new(
            "get_mail_message",
            "Get one mail of this tenant's mail log.",
            move |tenant: TenantContext, principal: Principal, input: MessageId| {
                let service = get_message.clone();
                async move {
                    let message = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(MailMessageResponse::from(message))
                }
            },
        )
        .requires(MESSAGES_READ)
        .read_only(),
    ]
}
