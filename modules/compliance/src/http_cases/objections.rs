//! Phản đối của bên bị yêu cầu gỡ nội dung theo yêu cầu của chủ thể quyền tác giả (NĐ 17/2023/NĐ-CP Điều 114).

use super::*;

/// Object to the temporary removal of your content at a rights holder's request.
///
/// Signed in, as the reported party (see `GET /respondent/cases`), while the content is temporarily removed and
/// before `objection_due_at`. Give your reasons and evidence and state that you take legal responsibility for the
/// objection. The content is shown again at once and your objection is sent to the reporter (Decree
/// 17/2023/ND-CP Article 114); without an objection the content is removed for good after the period.
#[endpoint(
    post,
    path = "/cases/{id}/objections",
    signed_in,
    operation_id = "object_compliance_case",
    params(("id" = Uuid, Path, description = "Id of the case.")),
    request_body = AnswerRequest,
    responses(
        (status = 201, description = "Your objection.", body = Data<CaseEntryResponse>, headers(("Location" = String, description = "Path of your cases."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "No such case about you; code `compliance.case_not_found`.", body = Problem),
        (status = 409, description = "Nothing to object to now (not removed at a rights holder's request, past `objection_due_at`, or already objected); code `compliance.objection_closed`.", body = Problem),
        (status = 412, description = "The case changed meanwhile; code `precondition_failed`: try again.", body = Problem),
        (status = 422, description = "A value is invalid; every problem in `errors`.", body = Problem),
    )
)]
pub(super) async fn object_case(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<AnswerRequest>,
) -> Result<Created<CaseEntryResponse>, Error> {
    let row = service.object_case(&tenant, &principal, id, &input.body, &input.files).await?;
    Ok(Created::new("/compliance/respondent/cases".to_owned(), row.into()))
}
