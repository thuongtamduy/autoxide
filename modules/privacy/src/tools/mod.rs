//! Tool MCP của module `privacy`. Mỗi tool: một kiểu đầu vào (kiểm như thân JSON của REST), permission như endpoint
//! REST tương ứng, thân là MỘT lời gọi service — kiểm quyền ở nút gốc nằm trong service, nên tool không làm được điều
//! REST cùng permission không làm được (luật kiến trúc 8).

mod breaches;
mod consent;
mod requests;
mod subjects;

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, SortChoicePageQuery};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use crate::controller::ControllerInput;
use crate::dossiers::{DossierChanges, DossierFilter};
use crate::http::{
    BreachRequest, BreachResponse, ConsentRequest, ConsentStateResponse, ControllerResponse,
    DossierExport, DossierRequest, DossierResponse, PurposeResponse, RequestResponse,
};
use crate::permissions::{
    BREACHES_MANAGE, BREACHES_READ, DOSSIERS_MANAGE, DOSSIERS_READ, REQUESTS_MANAGE, REQUESTS_READ,
};
use crate::request_lists::RequestFilter;
use crate::service::PrivacyService;

/// A request about your personal data (fields of `POST /api/v1/privacy/me/requests`, flat for MCP).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubmitRequestInput {
    /// `access`, `provide`, `rectify`, `delete`, `restrict`, `object`, `withdraw_consent` or `protect`.
    kind: String,
    /// What you ask, up to 5000 characters.
    #[serde(default)]
    details: String,
    /// The purpose concerned (withdrawing consent, objecting, restricting).
    purpose_id: Option<Uuid>,
    /// A parent or guardian making the request for a child: `parent`, `guardian` or `court_appointed`; omitted: the
    /// person themselves. Required for a child, except to withdraw consent, restrict or object.
    guardian_relation: Option<String>,
    /// Name of the parent or guardian, 1 to 200 characters (with `guardian_relation`).
    guardian_name: Option<String>,
    /// Email address to tell how the request stands; kept only with `guardian_relation`. Its owner must confirm it
    /// first through a mail (valid 7 days); no news is mailed there before. Deleted a day after the request closes, or
    /// when not confirmed in time.
    contact_email: Option<String>,
}

/// Người gửi thay trẻ em từ hai trường phẳng của tool (MCP không lồng kiểu): thiếu cả hai là chính chủ thể; thiếu một
/// thì service báo lỗi trường đó.
pub(crate) fn guardian(
    relation: Option<String>,
    name: Option<String>,
) -> Option<crate::consent::Guardian> {
    match (relation, name) {
        (None, None) => None,
        (relation, name) => Some(crate::consent::Guardian::new(
            relation.unwrap_or_default(),
            name.unwrap_or_default(),
        )),
    }
}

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
    /// `received`, `in_progress`, `completed`, `rejected`, `cancelled` or `lifted`.
    status: Option<String>,
    /// Only the requests of this data subject.
    user_id: Option<Uuid>,
    /// Only requests of this kind (`access`, `delete`…).
    kind: Option<String>,
    /// Only the requests assigned to this staff member.
    assignee_id: Option<Uuid>,
    /// Only open requests due (`due_at`) before this moment: now for overdue ones, a few days ahead for those soon due.
    due_before: Option<autoxide_kernel::time::Timestamp>,
    /// `received` (the default) or `due` (soonest deadline first).
    sort: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` or `desc`. Defaults to newest first for `received`, soonest first for `due`.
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
    /// For `rejected`: the legal ground (`legal_bases` whose `refuses` lists the kind, in `list_privacy_rules`); required to refuse
    /// `delete`, `withdraw_consent`, `restrict` or `object`.
    refusal_basis: Option<String>,
    /// The `version` of the request you read. When given, the change is made only if nobody changed the request since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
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
    /// For `subjects` (required): `individual` or `public`; after `public`, record `individual` too once each person
    /// is notified.
    method: Option<String>,
}

/// Which dossiers to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDossiersInput {
    /// `processing_activities`, `processing_impact` or `transfer_impact`.
    kind: Option<String>,
    /// `draft`, `final` or `submitted`.
    status: Option<String>,
    /// Only the versions of this dossier (the id of its version 1).
    series_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// One dossier version.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierIdInput {
    /// Id of the dossier version.
    id: Uuid,
}

/// A draft dossier to complete or discard.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierDraftInput {
    /// Id of the draft.
    id: Uuid,
    /// The `etag` of the draft you read. When given, the change is made only if nobody changed the draft since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// The tenant's legal-entity profile; it replaces the whole profile, so an omitted text means "not given".
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ControllerProfileInput {
    /// Name of the organisation, 1 to 200 characters.
    name: String,
    /// Enterprise or tax code, up to 50 characters.
    #[serde(default)]
    tax_code: String,
    /// Address of the head office, up to 500 characters.
    #[serde(default)]
    address: String,
    /// Legal representative, up to 200 characters.
    #[serde(default)]
    representative: String,
    /// Contact details of the organisation (phone, email), up to 500 characters.
    #[serde(default)]
    contact: String,
    /// Unit or staff in charge of personal data protection (name, title), up to 500 characters.
    #[serde(default)]
    protection_unit: String,
    /// Contact details of that unit or staff (phone, email), up to 500 characters.
    #[serde(default)]
    protection_contact: String,
    /// The `version` of the profile you read. When given, the change is made only if nobody changed the profile since
    /// (otherwise `precondition_failed`); `*`: only if there is a profile. Omit to make it without checking: read first,
    /// a profile set meanwhile is replaced.
    version: Option<String>,
}

/// Changes to a draft dossier.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateDossierInput {
    /// Id of the draft.
    id: Uuid,
    /// 1 to 200 characters.
    title: Option<String>,
    /// Items to change by key: a value replaces the item, `null` (or an empty text or list) removes it.
    #[schema(value_type = Option<Object>)]
    content: Option<serde_json::Map<String, serde_json::Value>>,
    /// The `etag` of the dossier version you read. When given, the change is made only if nobody changed the dossier version since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// The filing of a completed dossier.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierSubmissionInput {
    /// Id of the completed version.
    id: Uuid,
    /// When it was filed; default now.
    submitted_at: Option<autoxide_kernel::time::Timestamp>,
    /// The receipt or file number the authority gave, up to 200 characters.
    reference: Option<String>,
    /// The `etag` of the dossier version you read. When given, the change is made only if nobody changed the dossier version since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// Phân trang như REST (cùng kiểm, cùng lỗi).
pub(super) fn paging(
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
            "Withdraw your consent to a purpose, or refuse it (`granted: false`). Consent (`granted: true`) is not \
             recorded through MCP: send it to `PUT /api/v1/privacy/me/consents/{purpose_id}`, where an AI agent's \
             call waits for its owner's approval.",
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
        .requires_approval_for_agent_unless("granted", false)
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
            move |tenant: TenantContext, principal: Principal, input: SubmitRequestInput| {
                let service = submit.clone();
                async move {
                    let request = crate::requests::NewRequest {
                        kind: input.kind,
                        details: input.details,
                        purpose_id: input.purpose_id,
                        guardian: guardian(input.guardian_relation, input.guardian_name),
                        contact: input
                            .contact_email
                            .map(|email| crate::request_contact::Contact { email, locale: None }),
                    };
                    let request = service.submit_own_request(&tenant, &principal, request).await?;
                    Ok::<_, Error>(RequestResponse::for_subject(request))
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
                    Ok::<Page<RequestResponse>, Error>(page.map(RequestResponse::for_subject))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "list_requests",
            "List the data subject requests of the tenant with their deadlines, newest first or soonest due first \
             (`sort`); filter by `status`, `user_id`, `kind`, `assignee_id` or `due_before`.",
            move |tenant: TenantContext, principal: Principal, input: ListRequestsInput| {
                let service = requests.clone();
                async move {
                    let filter = RequestFilter {
                        status: input.status,
                        user_id: input.user_id,
                        kind: input.kind,
                        assignee_id: input.assignee_id,
                        due_before: input.due_before,
                        sort: input.sort,
                    };
                    let page = SortChoicePageQuery::new(
                        input.limit.map(|limit| limit.to_string()),
                        input.cursor,
                        input.order,
                    )
                    .with_count(input.count.unwrap_or(false));
                    let page = service.list_requests(&tenant, &principal, filter, page).await?;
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
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let closing = crate::request_closing::Closing {
                        outcome: input.outcome,
                        resolution: input.resolution,
                        refusal_basis: input.refusal_basis,
                    };
                    let request = service
                        .close_request(&tenant, &principal, input.id, closing, expected)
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
        .requires(BREACHES_MANAGE)
        // Như REST: ghi được cả khi khách chỉ đọc (hạn báo 72 giờ).
        .allowed_while_read_only(),
        Tool::new(
            "record_breach_notification",
            "Record that the authority or the subjects were notified of a breach; a public notice to the subjects is followed by an individual one before closing.",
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
        .requires(BREACHES_MANAGE)
        // Như REST: ghi được cả khi khách chỉ đọc (hạn báo 72 giờ).
        .allowed_while_read_only(),
    ]
    .into_iter()
    .chain(consent::tools(service))
    .chain(requests::tools(service))
    .chain(breaches::tools(service))
    .chain(subjects::tools(service))
    .chain(dossier_tools(service))
    .chain(controller_tools(service))
    .collect()
}

/// Tool của hồ sơ theo luật: cùng service, cùng permission với `/privacy/dossiers`.
fn dossier_tools(service: &Arc<PrivacyService>) -> Vec<Tool> {
    let (list, create, update) = (service.clone(), service.clone(), service.clone());
    let (finalize, submit, revise, export, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_dossiers",
            "List the processing register and impact assessment dossiers, every version, newest first.",
            move |tenant: TenantContext, principal: Principal, input: ListDossiersInput| {
                let service = list.clone();
                async move {
                    let filter = DossierFilter {
                        kind: input.kind,
                        status: input.status,
                        series_id: input.series_id,
                    };
                    let page = paging(input.limit, input.cursor, input.order, input.count)?;
                    let page = service.list_dossiers(&tenant, &principal, filter, &page).await?;
                    crate::http::dossier_responses(page)
                }
            },
        )
        .requires(DOSSIERS_READ)
        .read_only(),
        Tool::new(
            "export_dossier",
            "Export one dossier version item by item, with the legal name and basis of each item and the required \
             items still missing.",
            move |tenant: TenantContext, principal: Principal, input: DossierIdInput| {
                let service = export.clone();
                async move {
                    let exported = service.export_dossier(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(DossierExport::from(exported))
                }
            },
        )
        .requires(DOSSIERS_READ)
        .read_only(),
        Tool::new(
            "create_dossier",
            "Start a processing register or impact assessment dossier as a draft; `prefill: true` drafts items from \
             the declared purposes, the processors register and retention periods.",
            move |tenant: TenantContext, principal: Principal, input: DossierRequest| {
                let service = create.clone();
                async move {
                    let dossier = service.create_dossier(&tenant, &principal, input.into()).await?;
                    DossierResponse::try_from(dossier)
                }
            },
        )
        .requires(DOSSIERS_MANAGE),
        Tool::new(
            "update_dossier",
            "Edit the title or items of a draft dossier; `null` removes an item.",
            move |tenant: TenantContext, principal: Principal, input: UpdateDossierInput| {
                let service = update.clone();
                async move {
                    let changes = DossierChanges { title: input.title, content: input.content };
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let dossier = service
                        .update_dossier(&tenant, &principal, input.id, changes, expected)
                        .await?;
                    DossierResponse::try_from(dossier)
                }
            },
        )
        .requires(DOSSIERS_MANAGE),
        Tool::new(
            "finalize_dossier",
            "Complete a draft dossier once every required item is filled in; it no longer changes afterwards.",
            move |tenant: TenantContext, principal: Principal, input: DossierDraftInput| {
                let service = finalize.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let dossier =
                        service.finalize_dossier(&tenant, &principal, input.id, expected).await?;
                    DossierResponse::try_from(dossier)
                }
            },
        )
        .requires(DOSSIERS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "record_dossier_submission",
            "Record that a completed dossier was filed with the personal data protection authority (the server \
             never files it itself).",
            move |tenant: TenantContext, principal: Principal, input: DossierSubmissionInput| {
                let service = submit.clone();
                async move {
                    let dossier = service
                        .record_dossier_submission(
                            &tenant,
                            &principal,
                            input.id,
                            input.submitted_at,
                            input.reference,
                            autoxide_kernel::unstable::version::expected(input.version.as_deref())?,
                        )
                        .await?;
                    DossierResponse::try_from(dossier)
                }
            },
        )
        .requires(DOSSIERS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "revise_dossier",
            "Draft the next version of a completed dossier, copying its content, to update it.",
            move |tenant: TenantContext, principal: Principal, input: DossierIdInput| {
                let service = revise.clone();
                async move {
                    let dossier = service.revise_dossier(&tenant, &principal, input.id).await?;
                    DossierResponse::try_from(dossier)
                }
            },
        )
        .requires(DOSSIERS_MANAGE),
        Tool::new(
            "delete_dossier",
            "Discard a draft dossier (a completed version is never deleted).",
            move |tenant: TenantContext, principal: Principal, input: DossierDraftInput| {
                let service = delete.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    service.delete_dossier(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .requires(DOSSIERS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
    ]
}

/// An empty input, for a tool that takes no arguments.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoInput {}

/// Tool của hồ sơ pháp nhân: cùng service, cùng permission với `/privacy/controller` (`version` thay `If-Match`).
fn controller_tools(service: &Arc<PrivacyService>) -> Vec<Tool> {
    let (get, set) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_controller_profile",
            "Get the tenant's legal-entity profile for personal data protection (organisation name, tax code, address, \
             representative, data protection contact) that `create_dossier` with `prefill: true` copies into new \
             dossiers; `privacy.controller_not_set` when it was never set.",
            move |tenant: TenantContext, principal: Principal, _input: NoInput| {
                let service = get.clone();
                async move {
                    let controller = service.get_controller(&tenant, &principal).await?;
                    Ok::<_, Error>(ControllerResponse::from(controller))
                }
            },
        )
        .requires(DOSSIERS_READ)
        .read_only(),
        Tool::new(
            "set_controller_profile",
            "Set or replace the tenant's legal-entity profile for personal data protection; an omitted text is cleared. \
             Dossiers already started or completed keep the details they were made with. Send the `version` you read so \
             that you do not overwrite a change someone else made since (`precondition_failed`).",
            move |tenant: TenantContext, principal: Principal, input: ControllerProfileInput| {
                let service = set.clone();
                async move {
                    let seen =
                        input.version.as_deref().map_or(IfMatch::Missing, IfMatch::from_value);
                    let profile = ControllerInput {
                        name: input.name,
                        tax_code: input.tax_code,
                        address: input.address,
                        representative: input.representative,
                        contact: input.contact,
                        protection_unit: input.protection_unit,
                        protection_contact: input.protection_contact,
                    };
                    let controller =
                        service.set_controller(&tenant, &principal, profile, seen.into()).await?;
                    Ok::<_, Error>(ControllerResponse::from(controller))
                }
            },
        )
        .requires(DOSSIERS_MANAGE),
    ]
}
