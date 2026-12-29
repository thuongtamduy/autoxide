//! Xuất / xoá mọi dữ liệu về một chủ thể không có tài khoản, ở mọi module (`crate::subject_data`).

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Path, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::ConsentRecordResponse;
use super::subjects::SubjectResponse;
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE};
use crate::service::PrivacyService;
use crate::subject_data::{Reach, SubjectParts};

/// How to find what the other modules hold about a data subject.
#[derive(Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectDataRequest {
    /// The person's email address or phone number, required for a subject of kind `email` or `phone`: only a hash of
    /// it is kept, so it is checked against the hash and passed to every module. Never kept or returned. Omit it for
    /// kind `contact`; it may also be omitted while a request of the person keeps that address (`contact_email`).
    #[schema(write_only, example = "guest@example.com")]
    pub value: Option<String>,
    /// `true`: leave the other modules out, when nobody knows the value any more or it can no longer be checked (the
    /// secret key it was hashed with was removed). What they hold stays there. No effect for kind `contact`: its id is known, so the
    /// modules are always asked.
    #[schema(example = false)]
    pub skip_modules: Option<bool>,
}

impl From<SubjectDataRequest> for Reach {
    fn from(input: SubjectDataRequest) -> Self {
        Reach { value: input.value, skip_modules: input.skip_modules.unwrap_or_default() }
    }
}

/// Everything held about a data subject without an account.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubjectExport {
    /// The subject asked for. `consents` and `requests` also cover another registration of the same person, left by a
    /// root key rotation.
    pub subject: SubjectResponse,
    /// Every consent and withdrawal, oldest first.
    pub consents: Vec<ConsentRecordResponse>,
    /// The requests they made about their data, oldest first. Each lists in `left_out` what it does not show because it is
    /// about somebody else (an address another person left, how a guardian was identified).
    #[schema(value_type = Vec<Object>)]
    pub requests: Vec<Value>,
    /// What each other module holds, by module name (`null`: nothing); `null` when they were left out
    /// (`skip_modules`).
    #[schema(value_type = Option<Object>)]
    pub modules: Option<BTreeMap<String, Value>>,
}

impl SubjectExport {
    pub(crate) fn of(service: &PrivacyService, parts: SubjectParts) -> Self {
        SubjectExport {
            subject: SubjectResponse::of(service, parts.subject),
            consents: parts.consents.into_iter().map(ConsentRecordResponse::for_subject).collect(),
            requests: parts.requests,
            modules: parts.modules.map(|modules| {
                modules.into_iter().map(|(name, part)| (name.to_owned(), part)).collect()
            }),
        }
    }
}

/// Export everything held about a data subject without an account.
///
/// Their kind, birth date, consent history and requests, and what every other module holds about them, to send to them.
/// Recorded in the audit log. For a user, export through the account instead. Requires `privacy.requests.export` for
/// the whole tenant. The answer is not kept for replay: repeating the call with the same `Idempotency-Key` gets
/// `409 idempotency_result_not_kept`. An AI agent's call waits for a person's approval (202).
#[endpoint(
    post,
    path = "/subjects/{id}/export",
    permission = "privacy.requests.export",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    request_body = SubjectDataRequest,
    responses(
        (status = 200, description = "The subject's data.", body = Data<SubjectExport>),
        (status = 403, description = "Missing permission `privacy.requests.export` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id; code `privacy.subject_not_found`.", body = Problem),
        (status = 409, description = "The subject is a user account; code `privacy.subject_is_user`.", body = Problem),
        (status = 422, description = "`value` is missing, invalid or not this subject's; see `errors`.", body = Problem),
        (status = 503, description = "A module could not finish; send the call again. Code `kernel.subject_data_failed`.", body = Problem),
    )
)]
pub(super) async fn export_subject(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<SubjectDataRequest>,
) -> Result<NoStore<Data<SubjectExport>>, Error> {
    principal.require(&REQUESTS_EXPORT)?;
    let parts = service.export_subject(&tenant, &principal, id, input.into()).await?;
    Ok(NoStore(Data { data: SubjectExport::of(&service, parts) }))
}

/// Erase a data subject without an account.
///
/// Every other module erases what it holds about them, then their identifier (the email or phone number no longer finds
/// them), birth date and current consents are removed and their open requests closed; the consent history stays under
/// the bare id as proof. If a module fails, the subject stays and `503 kernel.subject_data_failed` names it: send the same call
/// again to finish (for an AI agent, with a new approval). For a user, delete the account instead; only a user (kind `user`) who has neither
/// an account nor access in this tenant is erased here: every module of this tenant deletes its part within moments, as after an
/// account deletion, their open requests close by themselves, and no other tenant is touched. Requires `privacy.requests.manage`
/// for the whole tenant. An AI agent's call waits for a person's approval (202).
#[endpoint(
    post,
    path = "/subjects/{id}/erase",
    permission = "privacy.requests.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    request_body = SubjectDataRequest,
    responses(
        (status = 204, description = "Erased; for a user, being erased by every module."),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id, or already erased; code `privacy.subject_not_found`.", body = Problem),
        (status = 409, description = "The subject is a user with an account or access in this tenant; code `privacy.subject_is_user`.", body = Problem),
        (status = 422, description = "`value` is missing, invalid or not this subject's; see `errors`.", body = Problem),
        (status = 503, description = "A module could not finish; send the call again. Code `kernel.subject_data_failed`.", body = Problem),
    )
)]
pub(super) async fn erase_subject(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<SubjectDataRequest>,
) -> Result<NoContent, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    service.erase_subject(&tenant, &principal, id, input.into()).await?;
    Ok(NoContent)
}
