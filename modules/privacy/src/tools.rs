//! Tool MCP của module `privacy`. Mỗi tool: một kiểu đầu vào (kiểm như thân JSON của REST), permission như endpoint
//! REST tương ứng, thân là MỘT lời gọi service — kiểm quyền ở nút gốc nằm trong service, nên tool không làm được điều
//! REST cùng permission không làm được (luật kiến trúc 8).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::{
    BreachRequest, BreachResponse, ConsentRequest, ConsentStateResponse, PurposeResponse,
    RequestResponse, SubmitRequest,
};
use crate::permissions::{BREACHES_MANAGE, BREACHES_READ, REQUESTS_MANAGE, REQUESTS_READ};
use crate::requests::RequestFilter;
use crate::service::PrivacyService;

/// Your answer to one purpose.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetConsentInput {
    /// Id of the purpose.
    purpose_id: Uuid,
    /// `true`: consent; `false`: refuse or withdraw.
    granted: bool,
    /// The notice version you read (`notice.version` of the purpose).
    notice_version: i32,
}

/// Which requests to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListRequestsInput {
    /// `received`, `in_progress`, `completed`, `rejected` or `cancelled`.
    status: Option<String>,
    /// Only the requests of this data subject.
    user_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A request to close.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseRequestInput {
    /// Id of the request.
    id: Uuid,
    /// `completed` (done) or `rejected` (not done, for a reason the law allows).
    outcome: String,
    /// What was done, or why not; 1 to 5000 characters.
    resolution: String,
}

/// Which breaches to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListBreachesInput {
    /// `open`, `contained` or `closed`.
    status: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A notification to record.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotificationInput {
    /// Id of the breach.
    id: Uuid,
    /// `authority` or `subjects`.
    target: String,
    /// When it was sent; default now.
    notified_at: Option<autoxide_kernel::time::Timestamp>,
    /// For `authority`: the receipt or file number.
    reference: Option<String>,
    /// For `subjects` (required): `individual` or `public`.
    method: Option<String>,
}

/// Phân trang như REST (cùng kiểm, cùng lỗi).
fn paging(
    limit: Option<u32>,
    cursor: Option<String>,
    order: Option<String>,
    count: Option<bool>,
) -> Result<autoxide_kernel::pagination::PageRequest, Error> {
    PageInput::new(limit, cursor, order).with_count(count.unwrap_or(false)).page()
}

pub(crate) fn all(service: &Arc<PrivacyService>) -> Vec<Tool> {
    // Mỗi tool giữ một bản `Arc` của service (clone `Arc` chỉ tăng bộ đếm tham chiếu).
    let (purposes, consent, consents) = (service.clone(), service.clone(), service.clone());
    let (submit, mine, requests, close) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let (breaches, breach, notify) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_purposes",
            "List the purposes personal data is processed for, each with the notice to read before consenting.",
            move |tenant: TenantContext, _principal: Principal, input: PageInput| {
                let service = purposes.clone();
                async move {
                    let page = service.list_purposes(&tenant, &input.page()?).await?;
                    Ok::<Page<PurposeResponse>, Error>(page.map(PurposeResponse::from))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "set_my_consent",
            "Give or withdraw your consent to a purpose. Consent must name the notice version in use.",
            move |tenant: TenantContext, principal: Principal, input: SetConsentInput| {
                let service = consent.clone();
                async move {
                    let request = ConsentRequest {
                        granted: input.granted,
                        notice_version: input.notice_version,
                        channel: Some("api".to_owned()),
                        evidence: None,
                    };
                    let state = service
                        .record_own_consent(&tenant, &principal, request.input(input.purpose_id, "api"))
                        .await?;
                    Ok::<_, Error>(ConsentStateResponse::from(state))
                }
            },
        )
        .idempotent()
        .for_any_signed_in(),
        Tool::new(
            "list_my_consents",
            "List your answers to each purpose: the latest answer, whether it counts now (`effective`), and \
             whether you must be asked again (`reconsent_required`).",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = consents.clone();
                async move {
                    let page = service
                        .list_consents(&tenant, &principal, principal.user_id(), &input.page()?)
                        .await?;
                    Ok::<Page<ConsentStateResponse>, Error>(page.map(ConsentStateResponse::from))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "submit_my_request",
            "Make a request about your personal data: access, provide, rectify, delete, restrict, object, \
             withdraw_consent or protect. The answer has its legal deadlines.",
            move |tenant: TenantContext, principal: Principal, input: SubmitRequest| {
                let service = submit.clone();
                async move {
                    let request = service.submit_own_request(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(RequestResponse::from(request))
                }
            },
        )
        .for_any_signed_in(),
        Tool::new(
            "list_my_requests",
            "List your requests about your personal data, newest first.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = mine.clone();
                async move {
                    let page = service.list_own_requests(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<RequestResponse>, Error>(page.map(RequestResponse::from))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "list_requests",
            "List the data subject requests of the tenant, newest first, with their deadlines; filter by `status` or \
             `user_id`.",
            move |tenant: TenantContext, principal: Principal, input: ListRequestsInput| {
                let service = requests.clone();
                async move {
                    let filter = RequestFilter { status: input.status, user_id: input.user_id };
                    let page =
                        service.list_requests(&tenant, &principal, filter, &paging(input.limit, input.cursor, input.order, input.count)?).await?;
                    Ok::<Page<RequestResponse>, Error>(page.map(RequestResponse::from))
                }
            },
        )
        .requires(REQUESTS_READ)
        .read_only(),
        Tool::new(
            "close_request",
            "Close a data subject request as `completed` or `rejected`, with what was done or why not.",
            move |tenant: TenantContext, principal: Principal, input: CloseRequestInput| {
                let service = close.clone();
                async move {
                    let request = service
                        .close_request(
                            &tenant,
                            &principal,
                            input.id,
                            input.outcome,
                            input.resolution,
                        )
                        .await?;
                    Ok::<_, Error>(RequestResponse::from(request))
                }
            },
        )
        .requires(REQUESTS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "list_breaches",
            "List the personal data breaches with their notification deadlines, newest first.",
            move |tenant: TenantContext, principal: Principal, input: ListBreachesInput| {
                let service = breaches.clone();
                async move {
                    let page = service
                        .list_breaches(&tenant, &principal, input.status, &paging(input.limit, input.cursor, input.order, input.count)?)
                        .await?;
                    Ok::<Page<BreachResponse>, Error>(page.map(BreachResponse::from))
                }
            },
        )
        .requires(BREACHES_READ)
        .read_only(),
        Tool::new(
            "record_breach",
            "Record a personal data breach; the answer has the deadline to notify the authority (and the subjects \
             when location or biometric data is concerned).",
            move |tenant: TenantContext, principal: Principal, input: BreachRequest| {
                let service = breach.clone();
                async move {
                    let breach = service.record_breach(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(BreachResponse::from(breach))
                }
            },
        )
        .requires(BREACHES_MANAGE),
        Tool::new(
            "record_breach_notification",
            "Record that the authority or the subjects were notified of a breach.",
            move |tenant: TenantContext, principal: Principal, input: NotificationInput| {
                let service = notify.clone();
                async move {
                    let notification = crate::breaches::NotificationInput {
                        target: input.target,
                        notified_at: input.notified_at,
                        reference: input.reference,
                        method: input.method,
                    };
                    let breach =
                        service.record_notification(&tenant, &principal, input.id, notification).await?;
                    Ok::<_, Error>(BreachResponse::from(breach))
                }
            },
        )
        .requires(BREACHES_MANAGE),
    ]
}
