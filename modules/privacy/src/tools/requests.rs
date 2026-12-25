//! Tool MCP về yêu cầu của chủ thể dữ liệu: cùng service, cùng permission với REST `/privacy/me/requests/{id}` và
//! `/privacy/requests…`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::{RequestResponse, SubjectDataResponse};
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE, REQUESTS_READ};
use crate::requests::{NewRequest, ReceivedRequest, RequestChanges};
use crate::service::PrivacyService;

/// One request.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestIdInput {
    /// Id of the request.
    id: Uuid,
}

/// A request a data subject made on another channel (letter, paper form, phone), recorded by staff.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordRequestInput {
    /// The data subject: a user id, or the id of a subject without an account (`resolve_subject`).
    user_id: Uuid,
    /// `access`, `provide`, `rectify`, `delete`, `restrict`, `object`, `withdraw_consent` or `protect`.
    kind: String,
    /// What was asked, up to 5000 characters.
    #[serde(default)]
    details: String,
    /// The purpose concerned (withdrawing consent, objecting, restricting).
    purpose_id: Option<Uuid>,
    /// `paper`, `call`, `sms`, `email` or `other`.
    channel: String,
    /// When it was received (deadlines count from it); default now. Not in the future, not more than a year ago.
    received_at: Option<Timestamp>,
    /// A parent or guardian made the request for a child: `parent`, `guardian` or `court_appointed`; omitted: the
    /// person themselves. Required for a child, except to withdraw consent, restrict or object.
    guardian_relation: Option<String>,
    /// Name of the parent or guardian, 1 to 200 characters (with `guardian_relation`).
    guardian_name: Option<String>,
    /// Email address to tell how the request stands, for a person without an account or the parent or guardian who
    /// made it. Unless it is the subject's own address on record (and no guardian), its owner must confirm it first
    /// through a mail (valid 7 days); no news is mailed there before. Deleted a day after the request closes, or when
    /// not confirmed in time.
    contact_email: Option<String>,
}

/// Changes to an open request; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateRequestInput {
    /// Id of the request.
    id: Uuid,
    /// The staff member handling it.
    assignee_id: Option<Uuid>,
    /// A processor or third party must act too: the longer legal deadline applies.
    third_parties: Option<bool>,
    /// `true`: the first answer was sent to the subject (status `in_progress`).
    responded: Option<bool>,
    /// The `version` of the request you read. When given, the change is made only if nobody changed the request since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// The one extension the law allows.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtendRequestInput {
    /// Id of the request.
    id: Uuid,
    /// Days to add, at most what the rules allow for this kind (`max_extension_days`).
    days: i32,
    /// Why, as told to the subject; 1 to 1000 characters.
    reason: String,
    /// The `version` of the request you read. When given, the change is made only if nobody changed the request since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// Lift a completed restriction or objection.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiftRequestInput {
    /// Id of the `restrict` or `object` request, closed as `completed`.
    id: Uuid,
    /// Why processing may resume (e.g. the subject withdrew the request); 1 to 1000 characters.
    reason: String,
    /// The `version` of the request you read. When given, the change is made only if nobody changed the request since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// Why staff confirm the address left with a request for its owner.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmContactInput {
    /// Id of the request whose address is `pending` (`contact_status`).
    id: Uuid,
    /// How staff know the address is theirs (e.g. the parent came in person and showed it); 1 to 1000 characters.
    reason: String,
    /// The `version` of the request you read. When given, the change is made only if nobody changed the request since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

pub(super) fn tools(service: &Arc<PrivacyService>) -> Vec<Tool> {
    let (mine, record, get, update) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let (extend, export, lift, contact) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_my_request",
            "Get one of your requests about your personal data, with its legal deadlines.",
            move |tenant: TenantContext, principal: Principal, input: RequestIdInput| {
                let service = mine.clone();
                async move {
                    let request = service.get_request(&tenant, &principal, input.id).await?;
                    // Như REST: không phải của người gọi thì coi như không có.
                    if request.user_id != principal.user_id() {
                        return Err(crate::requests::request_not_found(input.id));
                    }
                    Ok::<_, Error>(RequestResponse::for_subject(request))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "record_privacy_request",
            "Record a request a data subject with or without an account made on another channel (in person, letter, \
             paper form, phone), or a parent or guardian for a child; deadlines count from `received_at`.",
            move |tenant: TenantContext, principal: Principal, input: RecordRequestInput| {
                let service = record.clone();
                async move {
                    let received = ReceivedRequest {
                        user_id: input.user_id,
                        request: NewRequest {
                            kind: input.kind,
                            details: input.details,
                            purpose_id: input.purpose_id,
                            guardian: super::guardian(input.guardian_relation, input.guardian_name),
                            contact: input
                                .contact_email
                                .map(|email| crate::request_contact::Contact { email, locale: None }),
                        },
                        channel: input.channel,
                        received_at: input.received_at,
                    };
                    let request = service.record_request(&tenant, &principal, received).await?;
                    Ok::<_, Error>(RequestResponse::from(request))
                }
            },
        )
        .requires(REQUESTS_MANAGE),
        Tool::new(
            "get_privacy_request",
            "Get a data subject request with its legal deadlines.",
            move |tenant: TenantContext, principal: Principal, input: RequestIdInput| {
                let service = get.clone();
                async move {
                    let request = service.get_request(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(RequestResponse::for_reader(&principal, request))
                }
            },
        )
        .requires(REQUESTS_READ)
        .read_only(),
        Tool::new(
            "update_privacy_request",
            "Assign a request, mark that third parties must act, or record the first answer; deadlines are computed \
             again.",
            move |tenant: TenantContext, principal: Principal, input: UpdateRequestInput| {
                let service = update.clone();
                async move {
                    let changes = RequestChanges {
                        assignee_id: input.assignee_id,
                        third_parties: input.third_parties,
                        responded: input.responded,
                    };
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let request = service
                        .update_request(&tenant, &principal, input.id, changes, expected)
                        .await?;
                    Ok::<_, Error>(RequestResponse::from(request))
                }
            },
        )
        .requires(REQUESTS_MANAGE)
        .idempotent(),
        Tool::new(
            "extend_privacy_request",
            "Extend the deadline of a request, once; the reason is told to the subject.",
            move |tenant: TenantContext, principal: Principal, input: ExtendRequestInput| {
                let service = extend.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let (id, days, reason) = (input.id, input.days, input.reason);
                    let request = service
                        .extend_request(&tenant, &principal, id, days, reason, expected)
                        .await?;
                    Ok::<_, Error>(RequestResponse::from(request))
                }
            },
        )
        .requires(REQUESTS_MANAGE),
        Tool::new(
            "export_privacy_request_data",
            "Export the data of the subject of an open `access` or `provide` request, one entry per module. \
             Recorded in the audit log.",
            move |tenant: TenantContext, principal: Principal, input: RequestIdInput| {
                let service = export.clone();
                async move {
                    let data = service.export_request_data(&tenant, &principal, input.id).await?;
                    let modules =
                        data.into_iter().map(|(module, value)| (module.to_owned(), value)).collect();
                    Ok::<_, Error>(SubjectDataResponse { modules })
                }
            },
        )
        .requires(REQUESTS_EXPORT)
        .returns_secret()
        .requires_approval_for_agent(),
        Tool::new(
            "lift_privacy_restriction",
            "Lift a completed `restrict` or `object` request so processing may resume; the status becomes `lifted` \
             with the reason. Calling it again returns the request unchanged.",
            move |tenant: TenantContext, principal: Principal, input: LiftRequestInput| {
                let service = lift.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let request = service
                        .lift_restriction(&tenant, &principal, input.id, input.reason, expected)
                        .await?;
                    Ok::<_, Error>(RequestResponse::from(request))
                }
            },
        )
        .requires(REQUESTS_MANAGE)
        .idempotent()
        .requires_approval_for_agent(),
        Tool::new(
            "confirm_privacy_request_contact",
            "Confirm, for its owner, the email address left with a request (`contact_status` `pending`) once staff \
             checked it is theirs, with the reason; news of the request is then mailed there, including any told \
             before. Calling it again once confirmed returns the request unchanged.",
            move |tenant: TenantContext, principal: Principal, input: ConfirmContactInput| {
                let service = contact.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let request = service
                        .confirm_contact_for(&tenant, &principal, input.id, input.reason, expected)
                        .await?;
                    Ok::<_, Error>(RequestResponse::from(request))
                }
            },
        )
        .requires(REQUESTS_MANAGE)
        .idempotent()
        .requires_approval_for_agent(),
    ]
}
