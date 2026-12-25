//! Hồ sơ theo luật: sổ hoạt động xử lý, đánh giá tác động xử lý, đánh giá tác động chuyển dữ liệu ra nước ngoài.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::dossiers::{DossierChanges, DossierFilter, ExportItem, Exported, NewDossier};
use crate::entity::Dossier;
use crate::permissions::{DOSSIERS_MANAGE, DOSSIERS_READ};
use crate::service::PrivacyService;

/// A new dossier.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierRequest {
    /// `processing_activities` (register of processing activities), `processing_impact` (processing impact
    /// assessment) or `transfer_impact` (impact assessment of transferring personal data abroad).
    #[schema(example = "processing_impact")]
    pub kind: String,
    /// 1 to 200 characters, e.g. the processing activity it covers.
    #[schema(example = "Customer accounts and orders")]
    pub title: String,
    /// Items by key: a text, or a list of text lines, as `GET /api/v1/privacy/rules` lists them for `kind` (`dossiers`).
    #[serde(default)]
    #[schema(value_type = Object)]
    pub content: Map<String, Value>,
    /// `true`: fill the items that have a `prefill` source and are not in `content` from what the server already
    /// knows (declared purposes, the processors register, retention periods). Review before completing.
    #[serde(default)]
    pub prefill: bool,
}

impl From<DossierRequest> for NewDossier {
    fn from(input: DossierRequest) -> Self {
        NewDossier {
            kind: input.kind,
            title: input.title,
            content: input.content,
            prefill: input.prefill,
        }
    }
}

/// Changes to a draft; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateDossierBody {
    pub title: Option<String>,
    /// Items to change by key: a value replaces the item, `null` (or an empty text or list) removes it; items not
    /// named stay. A draft follows the rules in force: its `rule_version` moves to them on each edit.
    #[schema(value_type = Option<Object>)]
    pub content: Option<Map<String, Value>>,
}

impl From<UpdateDossierBody> for DossierChanges {
    fn from(input: UpdateDossierBody) -> Self {
        DossierChanges { title: input.title, content: input.content }
    }
}

/// The filing of a completed dossier with the personal data protection authority.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierSubmissionRequest {
    /// When it was filed; default now. Not before the dossier was completed, not in the future.
    pub submitted_at: Option<Timestamp>,
    /// The receipt or file number the authority gave, up to 200 characters.
    pub reference: Option<String>,
}

/// Which dossiers to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DossiersFilter {
    /// `processing_activities`, `processing_impact` or `transfer_impact`.
    pub kind: Option<String>,
    /// `draft`, `final` or `submitted`.
    pub status: Option<String>,
    /// Only the versions of this dossier (the id of its version 1).
    pub series_id: Option<Uuid>,
}

/// One version of a dossier.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DossierResponse {
    pub id: Uuid,
    /// Id of version 1; shared by every version of the dossier.
    pub series_id: Uuid,
    /// Starts at 1; updating a completed dossier drafts the next version.
    pub version: i32,
    pub kind: String,
    pub title: String,
    /// `draft` (editable), `final` (completed, no longer changes) or `submitted` (filed with the authority).
    pub status: String,
    /// Items by key (see `GET /api/v1/privacy/rules`, `dossiers`).
    #[schema(value_type = Object)]
    pub content: Value,
    /// `effective_from` of the rules whose items this version follows: for a completed version, those in force when it
    /// was completed; for a draft, those in force at its last change (a draft always moves to the rules in force when
    /// it is edited or completed).
    pub rule_version: String,
    /// The newer version that replaced this one, once that one is completed.
    pub superseded_by: Option<Uuid>,
    pub finalized_at: Option<Timestamp>,
    pub submitted_at: Option<Timestamp>,
    pub submission_reference: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// For a filed version still in force: the deadline to file an update after a change the law names (Decree
    /// 356/2025/ND-CP, Article 20) that the server saw; `null` while nothing needs updating.
    pub update_due_at: Option<Timestamp>,
    /// What set that deadline: `new_purpose` (a purpose was declared: the next six-month mark from the first filing)
    /// or `protection_contact` (the data protection unit or contact changed: 10 days).
    pub update_reason: Option<String>,
    /// Changes with every edit of this record (not `version`, the number of the dossier version): the `ETag` of the REST
    /// responses. Send it back as `version` of the MCP tools that change, complete or delete it.
    #[schema(example = "1796112000000000")]
    pub etag: String,
}

// Nội dung đọc qua đúng MỘT chỗ (`parse_content`): hỏng thì lỗi nội bộ, như service — không trả `null` lặng lẽ.
impl TryFrom<Dossier> for DossierResponse {
    type Error = Error;

    fn try_from(dossier: Dossier) -> Result<Self, Error> {
        let content = Value::Object(crate::dossiers::parse_content(&dossier)?);
        Ok(DossierResponse {
            id: dossier.id,
            series_id: dossier.series_id,
            version: dossier.version,
            kind: dossier.kind,
            title: dossier.title,
            status: dossier.status,
            content,
            rule_version: dossier.rule_version,
            superseded_by: dossier.superseded_by,
            finalized_at: dossier.finalized_at,
            submitted_at: dossier.submitted_at,
            submission_reference: dossier.submission_reference,
            created_by: dossier.created_by,
            created_at: dossier.created_at,
            updated_at: dossier.updated_at,
            update_due_at: dossier.update_due_at,
            update_reason: dossier.update_reason,
            etag: autoxide_kernel::unstable::version::text(dossier.updated_at),
        })
    }
}

/// Một trang hồ sơ thành trang trả về (REST và MCP).
pub(crate) fn responses(page: Page<Dossier>) -> Result<Page<DossierResponse>, Error> {
    let Page { data, pagination } = page;
    let data = data.into_iter().map(DossierResponse::try_from).collect::<Result<Vec<_>, _>>()?;
    Ok(Page { data, pagination })
}

/// A dossier version laid out for filing or archiving: every item in the order of the legal form, with its legal
/// name and basis.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DossierExport {
    pub id: Uuid,
    pub series_id: Uuid,
    pub version: i32,
    pub kind: String,
    /// The dossier as the legal text names it (Vietnamese).
    pub name: String,
    pub title: String,
    pub status: String,
    /// Who must make it, when it is updated and where it is filed (Vietnamese).
    pub obligations: String,
    /// The legal basis of the dossier (Vietnamese citation).
    pub basis: String,
    /// `effective_from` of the rules the items follow.
    pub rule_version: String,
    /// The legal texts of those rules.
    pub sources: Vec<String>,
    pub items: Vec<ExportItem>,
    /// Keys of required items not filled in; empty once the dossier can be completed.
    pub missing: Vec<String>,
    pub finalized_at: Option<Timestamp>,
    pub submitted_at: Option<Timestamp>,
    pub submission_reference: Option<String>,
    pub exported_at: Timestamp,
}

impl From<Exported> for DossierExport {
    fn from(exported: Exported) -> Self {
        let Exported { dossier, rule, sources, items, missing } = exported;
        DossierExport {
            id: dossier.id,
            series_id: dossier.series_id,
            version: dossier.version,
            kind: dossier.kind,
            name: rule.name,
            title: dossier.title,
            status: dossier.status,
            obligations: rule.obligations,
            basis: rule.basis,
            rule_version: dossier.rule_version,
            sources,
            items,
            missing,
            finalized_at: dossier.finalized_at,
            submitted_at: dossier.submitted_at,
            submission_reference: dossier.submission_reference,
            exported_at: Timestamp::now(),
        }
    }
}

fn tagged(dossier: Dossier) -> Result<Tagged<DossierResponse>, Error> {
    Ok(Tagged { version: dossier.updated_at, data: dossier.try_into()? })
}

const NOT_FOUND: &str = "No dossier with this id; code `privacy.dossier_not_found`.";

/// Start a dossier: the processing register or an impact assessment.
///
/// Creates version 1 as a draft. The items each kind must contain come from the rules in force
/// (`GET /api/v1/privacy/rules`, `dossiers`); `prefill: true` drafts some from what the server knows. Requires
/// `privacy.dossiers.manage` for the whole tenant.
#[endpoint(
    post,
    path = "/dossiers",
    permission = "privacy.dossiers.manage",
    request_body = DossierRequest,
    responses(
        (status = 201, description = "The draft.", body = Data<DossierResponse>),
        (status = 403, description = "Missing permission `privacy.dossiers.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "`kind`, `title` or an item of `content` is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn create_dossier(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<DossierRequest>,
) -> Result<Created<DossierResponse>, Error> {
    principal.require(&DOSSIERS_MANAGE)?;
    let dossier = service.create_dossier(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/privacy/dossiers/{}", dossier.id), dossier.try_into()?))
}

/// List the dossiers, every version.
///
/// Requires `privacy.dossiers.read` for the whole tenant. Newest first unless `order=asc`. A completed version gets
/// `superseded_by` once a newer version of the same dossier is completed.
#[endpoint(
    get,
    path = "/dossiers",
    permission = "privacy.dossiers.read",
    params(PageQuery, DossiersFilter),
    responses(
        (status = 200, description = "One page of dossier versions.", body = Page<DossierResponse>),
        (status = 403, description = "Missing permission `privacy.dossiers.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "`kind`, `status` or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_dossiers(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
    Query(filter): Query<DossiersFilter>,
) -> Result<Page<DossierResponse>, Error> {
    principal.require(&DOSSIERS_READ)?;
    let request = PageRequest::try_from(query)?;
    let filter =
        DossierFilter { kind: filter.kind, status: filter.status, series_id: filter.series_id };
    let page = service.list_dossiers(&tenant, &principal, filter, &request).await?;
    responses(page)
}

/// Get one dossier version.
///
/// Requires `privacy.dossiers.read` for the whole tenant.
#[endpoint(
    get,
    path = "/dossiers/{id}",
    permission = "privacy.dossiers.read",
    params(("id" = Uuid, Path, description = "Id of the dossier version.")),
    responses(
        (status = 200, description = "The dossier version.", body = Data<DossierResponse>, etag),
        (status = 403, description = "Missing permission `privacy.dossiers.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = NOT_FOUND, body = Problem),
    )
)]
pub(super) async fn get_dossier(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<DossierResponse>, Error> {
    principal.require(&DOSSIERS_READ)?;
    let dossier = service.get_dossier(&tenant, &principal, id).await?;
    tagged(dossier)
}

/// Edit a draft dossier.
///
/// Requires `privacy.dossiers.manage` for the whole tenant. Only a draft changes; a completed version is updated by
/// drafting the next one (`POST /api/v1/privacy/dossiers/{id}/revisions`).
#[endpoint(
    patch,
    path = "/dossiers/{id}",
    permission = "privacy.dossiers.manage",
    params(("id" = Uuid, Path, description = "Id of the draft."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateDossierBody,
    responses(
        (status = 200, description = "The draft after the change.", body = Data<DossierResponse>, etag),
        (status = 403, description = "Missing permission `privacy.dossiers.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = NOT_FOUND, body = Problem),
        (status = 409, description = "Not a draft; code `privacy.dossier_not_draft`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "`title` or an item of `content` is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn update_dossier(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateDossierBody>,
) -> Result<Tagged<DossierResponse>, Error> {
    principal.require(&DOSSIERS_MANAGE)?;
    let expected = if_match.expected()?;
    let dossier = service.update_dossier(&tenant, &principal, id, input.into(), expected).await?;
    tagged(dossier)
}

/// Complete a draft dossier.
///
/// Checks every required item of the rules in force today is filled in, then the version no longer changes
/// (`final`); the previous version of the dossier gets `superseded_by`. Requires `privacy.dossiers.manage` for the
/// whole tenant. An AI agent's call waits for a person's approval (202).
#[endpoint(
    post,
    path = "/dossiers/{id}/finalize",
    permission = "privacy.dossiers.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the draft."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    responses(
        (status = 200, description = "The completed version.", body = Data<DossierResponse>, etag),
        (status = 403, description = "Missing permission `privacy.dossiers.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = NOT_FOUND, body = Problem),
        (status = 409, description = "Not a draft; code `privacy.dossier_not_draft`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "Required items are missing (`required`) or an item is not in the rules in force (`unknown`); see `errors`, one per item.", body = Problem),
    )
)]
pub(super) async fn finalize_dossier(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<DossierResponse>, Error> {
    principal.require(&DOSSIERS_MANAGE)?;
    let expected = if_match.expected()?;
    let dossier = service.finalize_dossier(&tenant, &principal, id, expected).await?;
    tagged(dossier)
}

/// Record that a completed dossier was filed with the authority.
///
/// The server never files anything itself: file it (the authority's portal or on paper), then record when and the
/// receipt number. Requires `privacy.dossiers.manage` for the whole tenant. An AI agent's call waits for a person's
/// approval (202).
#[endpoint(
    post,
    path = "/dossiers/{id}/submission",
    permission = "privacy.dossiers.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the completed version."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = DossierSubmissionRequest,
    responses(
        (status = 200, description = "The version, now `submitted`.", body = Data<DossierResponse>, etag),
        (status = 403, description = "Missing permission `privacy.dossiers.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = NOT_FOUND, body = Problem),
        (status = 409, description = "Still a draft (`privacy.dossier_not_final`), already recorded (`privacy.dossier_already_submitted`), replaced by a newer version (`privacy.dossier_superseded`), or a kind that is kept, not filed (`privacy.dossier_not_filed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "`submitted_at` or `reference` is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn record_dossier_submission(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<DossierSubmissionRequest>,
) -> Result<Tagged<DossierResponse>, Error> {
    principal.require(&DOSSIERS_MANAGE)?;
    let expected = if_match.expected()?;
    let dossier = service
        .record_dossier_submission(
            &tenant,
            &principal,
            id,
            input.submitted_at,
            input.reference,
            expected,
        )
        .await?;
    tagged(dossier)
}

/// Draft the next version of a completed dossier.
///
/// Copies the content of the latest version into a new draft (`version + 1`), to update the dossier when the
/// processing changes. Requires `privacy.dossiers.manage` for the whole tenant.
#[endpoint(
    post,
    path = "/dossiers/{id}/revisions",
    permission = "privacy.dossiers.manage",
    params(("id" = Uuid, Path, description = "Id of the latest version.")),
    responses(
        (status = 201, description = "The new draft.", body = Data<DossierResponse>),
        (status = 403, description = "Missing permission `privacy.dossiers.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = NOT_FOUND, body = Problem),
        (status = 409, description = "A draft already exists (`privacy.dossier_draft_exists`), or this version was replaced (`privacy.dossier_superseded`).", body = Problem),
    )
)]
pub(super) async fn revise_dossier(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Created<DossierResponse>, Error> {
    principal.require(&DOSSIERS_MANAGE)?;
    let dossier = service.revise_dossier(&tenant, &principal, id).await?;
    Ok(Created::new(format!("/privacy/dossiers/{}", dossier.id), dossier.try_into()?))
}

/// Export a dossier version for filing or archiving.
///
/// Every item in the order of the legal form, with its legal name, basis and value, and the required items still
/// missing. Requires `privacy.dossiers.read` for the whole tenant.
#[endpoint(
    get,
    path = "/dossiers/{id}/export",
    permission = "privacy.dossiers.read",
    params(("id" = Uuid, Path, description = "Id of the dossier version.")),
    responses(
        (status = 200, description = "The dossier laid out item by item.", body = Data<DossierExport>),
        (status = 403, description = "Missing permission `privacy.dossiers.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = NOT_FOUND, body = Problem),
    )
)]
pub(super) async fn export_dossier(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<DossierExport>, Error> {
    principal.require(&DOSSIERS_READ)?;
    let exported = service.export_dossier(&tenant, &principal, id).await?;
    Ok(Data { data: exported.into() })
}

/// Discard a draft dossier.
///
/// Only a draft can be discarded (a completed version is never deleted); afterwards a new version can be drafted
/// again. Requires `privacy.dossiers.manage` for the whole tenant. An AI agent's call waits for a person's approval
/// (202).
#[endpoint(
    delete,
    path = "/dossiers/{id}",
    permission = "privacy.dossiers.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the draft."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    responses(
        (status = 204, description = "Discarded."),
        (status = 403, description = "Missing permission `privacy.dossiers.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = NOT_FOUND, body = Problem),
        (status = 409, description = "Not a draft; code `privacy.dossier_not_draft`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
pub(super) async fn delete_dossier(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.require(&DOSSIERS_MANAGE)?;
    let expected = if_match.expected()?;
    service.delete_dossier(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}
