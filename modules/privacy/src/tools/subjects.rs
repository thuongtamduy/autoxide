//! Tool MCP về chủ thể không tài khoản, ngày sinh (trẻ em), đồng ý của họ hay của cha mẹ / người giám hộ, link rút,
//! xuất / xoá: cùng service, cùng permission với REST `/privacy/subjects…`. Rút qua link (`POST /privacy/withdrawals`)
//! không có tool: việc của chính người nhận thư, không đăng nhập.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::consent::{ConsentInput, Party};
use crate::http::{
    ConsentRecordResponse, ConsentStateResponse, RequestTokenResponse, SubjectDataRequest,
    SubjectExport, SubjectResponse, WithdrawalTokenResponse,
};
use crate::permissions::{CONSENTS_READ, CONSENTS_RECORD, REQUESTS_EXPORT, REQUESTS_MANAGE};
use crate::service::PrivacyService;

/// A data subject to find, or register the first time.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveSubjectInput {
    /// `email`, `phone` (international format, `+84…`), `contact` (id of a person record of another module) or
    /// `user` (a user id).
    kind: String,
    /// The email address, phone number or id. Kept only as a keyed hash.
    value: String,
}

/// One data subject.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectIdInput {
    /// Id of the subject.
    id: Uuid,
}

/// A data subject without an account, and how to find what the other modules hold about them.
#[derive(Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectDataInput {
    /// Id of the subject.
    id: Uuid,
    /// The person's email address or phone number, required for kind `email` or `phone`: only a hash of it is kept, so it
    /// is checked and passed to every module. Never kept or returned. Omit it for kind `contact`;
    /// it may also be omitted while a request of the person keeps that address (`contact_email`).
    #[schema(write_only)]
    value: Option<String>,
    /// `true`: leave the other modules out, when nobody knows the value any more or it can no longer be checked (the
    /// secret key it was hashed with was removed). No effect for kind `contact`, whose id is known.
    skip_modules: Option<bool>,
}

impl SubjectDataInput {
    fn reach(self) -> (Uuid, crate::subject_data::Reach) {
        let request = SubjectDataRequest { value: self.value, skip_modules: self.skip_modules };
        (self.id, request.into())
    }
}

/// The birth date of a data subject.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BirthDateInput {
    /// Id of the subject.
    id: Uuid,
    /// `YYYY-MM-DD`; `null` clears it.
    birth_date: Option<String>,
}

/// Why an adult data subject has a legal representative.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepresentativeInput {
    /// Id of the subject.
    id: Uuid,
    /// The ground, 1 to 500 characters (e.g. the number and date of a court decision); `null` clears it.
    basis: Option<String>,
}

/// A data subject whose consents to list, paged.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectPageInput {
    /// Id of the subject.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A consent or withdrawal of a data subject, or of a child's parent or guardian.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordSubjectConsentInput {
    /// Id of the subject.
    id: Uuid,
    /// Id of the purpose.
    purpose_id: Uuid,
    /// `true`: consent; `false`: refuse or withdraw.
    granted: bool,
    /// The notice version the person read; must be the one in use.
    notice_version: i32,
    /// `paper`, `call`, `sms`, `email` or `other`.
    channel: String,
    /// Proof of the answer, up to 500 characters.
    evidence: Option<String>,
    /// A parent or guardian answers on behalf of a child: `parent`, `guardian` or `court_appointed`; omitted: the person themselves.
    guardian_relation: Option<String>,
    /// Name of the parent or guardian answering, 1 to 200 characters (with `guardian_relation`).
    guardian_name: Option<String>,
}

/// A data subject to give a request link to.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestTokenInput {
    /// Id of the subject (without an account).
    id: Uuid,
}

/// A data subject and a purpose.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WithdrawalTokenInput {
    /// Id of the subject or user.
    id: Uuid,
    /// Id of the purpose.
    purpose_id: Uuid,
}

/// Your own birth date (`PUT /api/v1/privacy/me/birth-date`).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnBirthDateInput {
    /// `YYYY-MM-DD`; not in the future, not before 1900.
    birth_date: String,
}

pub(super) fn tools(service: &Arc<PrivacyService>) -> Vec<Tool> {
    let own_birth = service.clone();
    let (resolve, get, birth) = (service.clone(), service.clone(), service.clone());
    let representative = service.clone();
    let (consents, history, record) = (service.clone(), service.clone(), service.clone());
    let (token, export, erase) = (service.clone(), service.clone(), service.clone());
    let request_token = service.clone();
    vec![
        Tool::new(
            "resolve_subject",
            "Find a data subject without an account by email, phone number or contact id (or a user by id), \
             registering it the first time; the email or phone number is never returned.",
            move |tenant: TenantContext, principal: Principal, input: ResolveSubjectInput| {
                let service = resolve.clone();
                async move {
                    let subject =
                        service.resolve_subject(&tenant, &principal, &input.kind, &input.value).await?;
                    Ok::<_, Error>(SubjectResponse::of(&service, subject))
                }
            },
        )
        .requires(CONSENTS_RECORD)
        .idempotent(),
        Tool::new(
            "get_subject",
            "Get a data subject: kind, birth date, and whose consent counts for them now (`requires`).",
            move |tenant: TenantContext, principal: Principal, input: SubjectIdInput| {
                let service = get.clone();
                async move {
                    let subject = service.get_subject(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(SubjectResponse::of(&service, subject))
                }
            },
        )
        .requires(CONSENTS_READ)
        .read_only(),
        Tool::new(
            "set_subject_birth_date",
            "Record or clear the birth date of a data subject: a child then needs a parent's or guardian's consent.",
            move |tenant: TenantContext, principal: Principal, input: BirthDateInput| {
                let service = birth.clone();
                async move {
                    let subject =
                        service.set_birth_date(&tenant, &principal, input.id, input.birth_date).await?;
                    Ok::<_, Error>(SubjectResponse::of(&service, subject))
                }
            },
        )
        .requires(CONSENTS_RECORD)
        .idempotent(),
        Tool::new(
            "set_subject_representative",
            "Record or clear that an adult data subject has a legal representative (lacks, or has limited, legal \
             capacity): only the representative's consent then counts, and they make requests for the person.",
            move |tenant: TenantContext, principal: Principal, input: RepresentativeInput| {
                let service = representative.clone();
                async move {
                    let subject =
                        service.set_representative(&tenant, &principal, input.id, input.basis).await?;
                    Ok::<_, Error>(SubjectResponse::of(&service, subject))
                }
            },
        )
        .requires(CONSENTS_RECORD)
        .idempotent(),
        Tool::new(
            "list_subject_consents",
            "List a data subject's latest answer to each purpose, whether it counts now and whose consent is required.",
            move |tenant: TenantContext, principal: Principal, input: SubjectPageInput| {
                let service = consents.clone();
                async move {
                    let page = super::paging(input.limit, input.cursor, input.order, input.count)?;
                    let page = service.list_consents(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<ConsentStateResponse>, Error>(page.map(ConsentStateResponse::from))
                }
            },
        )
        .requires(CONSENTS_READ)
        .read_only(),
        Tool::new(
            "list_subject_consent_history",
            "List the history of a data subject's consents and withdrawals, including a guardian's, newest first.",
            move |tenant: TenantContext, principal: Principal, input: SubjectPageInput| {
                let service = history.clone();
                async move {
                    let page = super::paging(input.limit, input.cursor, input.order, input.count)?;
                    let page = service.consent_history(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<ConsentRecordResponse>, Error>(page.map(|record| ConsentRecordResponse::for_reader(&principal, record)))
                }
            },
        )
        .requires(CONSENTS_READ)
        .read_only(),
        Tool::new(
            "record_subject_consent",
            "Record a withdrawal or refusal (`granted: false`) of a data subject given on paper, by phone, sms or \
             email; it ends both the person's and the guardian's consent. A consent (`granted: true`) is not recorded \
             through MCP: send it to `PUT /api/v1/privacy/subjects/{id}/consents/{purpose_id}`, where an AI agent's \
             call waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: RecordSubjectConsentInput| {
                let service = record.clone();
                async move {
                    let consent = ConsentInput {
                        purpose_id: input.purpose_id,
                        granted: input.granted,
                        notice_version: input.notice_version,
                        channel: input.channel,
                        evidence: input.evidence,
                        party: match (input.guardian_relation, input.guardian_name) {
                            (None, None) => Party::Subject,
                            (relation, name) => Party::Guardian(crate::consent::Guardian::new(
                                relation.unwrap_or_default(),
                                name.unwrap_or_default(),
                            )),
                        },
                    };
                    let state =
                        service.record_subject_consent_for(&tenant, &principal, input.id, consent).await?;
                    Ok::<_, Error>(ConsentStateResponse::from(state))
                }
            },
        )
        .requires_approval_for_agent_unless("granted", false)
        .requires(CONSENTS_RECORD),
        Tool::new(
            "get_subject_withdrawal_token",
            "Get the token of a link that lets a data subject withdraw consent to a purpose without an account, to \
             put in the mails sent to them.",
            move |tenant: TenantContext, principal: Principal, input: WithdrawalTokenInput| {
                let service = token.clone();
                async move {
                    let token = service
                        .withdrawal_token_for(&tenant, &principal, input.id, input.purpose_id)
                        .await?;
                    Ok::<_, Error>(WithdrawalTokenResponse { token })
                }
            },
        )
        .requires(CONSENTS_RECORD)
        .idempotent(),
        // Không đánh dấu read-only dù không ghi gì: token mở được việc gửi yêu cầu thay người đó — xếp như tool ghi.
        Tool::new(
            "get_subject_request_token",
            "Get the token of a link that lets a data subject without an account make requests (see, correct, delete \
             their data) without signing in, valid for 30 days; send it only to the person's own address.",
            move |tenant: TenantContext, principal: Principal, input: RequestTokenInput| {
                let service = request_token.clone();
                async move {
                    let issued = service.request_token_for(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(RequestTokenResponse {
                        token: issued.token,
                        expires_at: issued.expires_at,
                    })
                }
            },
        )
        .requires(REQUESTS_MANAGE)
        // Như REST (`NoStore`): token là thông tin đăng nhập tạm, không lưu bản trả lời.
        .returns_secret(),
        Tool::new(
            "export_subject",
            "Export everything held about a data subject without an account: kind, birth date, consent history, their requests, and what \
             every other module holds. Recorded in the audit log.",
            move |tenant: TenantContext, principal: Principal, input: SubjectDataInput| {
                let service = export.clone();
                async move {
                    let (id, reach) = input.reach();
                    let parts = service.export_subject(&tenant, &principal, id, reach).await?;
                    Ok::<_, Error>(SubjectExport::of(&service, parts))
                }
            },
        )
        .requires(REQUESTS_EXPORT)
        // Như REST (`NoStore`): dữ liệu cá nhân của mọi module, không lưu bản trả lời.
        .returns_secret()
        .requires_approval_for_agent(),
        Tool::new(
            "erase_subject",
            "Erase a data subject without an account: what every other module holds about them, then their identifier, \
             birth date and current consents; the consent history stays under the bare id as proof. If a module fails, \
             call again to finish. Also takes a user who has neither an account nor access in this tenant.",
            move |tenant: TenantContext, principal: Principal, input: SubjectDataInput| {
                let service = erase.clone();
                async move {
                    let (id, reach) = input.reach();
                    service.erase_subject(&tenant, &principal, id, reach).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(id))
                }
            },
        )
        .requires(REQUESTS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "set_own_birth_date",
            "Give your own birth date, once: while you are a child, your consent then counts only with a parent's or \
             guardian's. The same date again changes nothing; another is refused (staff correct it).",
            move |tenant: TenantContext, principal: Principal, input: OwnBirthDateInput| {
                let service = own_birth.clone();
                async move {
                    let subject =
                        service.set_own_birth_date(&tenant, &principal, &input.birth_date).await?;
                    Ok::<SubjectResponse, Error>(SubjectResponse::of(&service, subject))
                }
            },
        )
        .for_any_signed_in(),
    ]
}
