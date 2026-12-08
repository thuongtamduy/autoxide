//! Route REST của sổ bên xử lý và hồ sơ chuyển dữ liệu ra nước ngoài (G22 mục 5) dưới `/api/v1/compliance`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use crate::permissions::PRIVACY_READ;
use crate::service::ComplianceService;
use crate::transfers::{Declaration, FilingView, NewFiling, ProcessorView, TransferAssessment};

pub(crate) fn routes() -> Routes<Arc<ComplianceService>> {
    routes![
        list_processors,
        declare_processor,
        transfer_assessment,
        list_transfer_filings,
        record_transfer_filing,
        get_transfer_filing,
    ]
}

/// List the parties that receive the tenant's personal data.
///
/// Requires `compliance.privacy.read`. Built from what every module sends out now (AI provider, mail server, file
/// storage, carriers, webhook endpoints, tracking tags) and the tenant's declarations. `abroad` marks a cross-border
/// transfer (Vietnam: Personal Data Protection Law 91/2025/QH15 Article 20); `filing_due_at` is when the impact
/// assessment naming it is due.
#[endpoint(
    get,
    path = "/processors",
    permission = "compliance.privacy.read",
    operation_id = "list_compliance_processors",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of processors, by key.", body = Page<ProcessorView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `compliance.privacy.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; every problem in `errors`.", body = Problem),
    )
)]
async fn list_processors(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<ProcessorView>, Error> {
    principal.require(&PRIVACY_READ)?;
    service.list_processors(&tenant, &principal, &PageRequest::try_from(page)?).await
}

/// What the tenant declares about a processor. Each field replaces the previous declaration; leave one out (or send
/// `null`) to clear it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = ComplianceProcessorDeclarationRequest)]
pub(crate) struct DeclarationRequest {
    /// Country (ISO 3166-1 alpha-2) where the data goes, when the module does not know it or the contract says
    /// otherwise, e.g. `VN`.
    pub country: Option<String>,
    /// An exception of the legal rule `privacy.cross_border` that applies, e.g. `contract_logistics_payment`.
    pub exemption: Option<String>,
    /// When personal data was first sent to this party (RFC 3339), if known: the filing is due from it instead of
    /// when the register first saw the party.
    pub first_transfer_at: Option<Timestamp>,
    /// Why, for the record (at most 2000 characters). Required when `country` differs from the country the module
    /// knows.
    pub note: Option<String>,
}

/// Declare the country of a processor, or an exception for it.
///
/// Requires `compliance.privacy.manage`. The tenant answers for what it declares; the declaration is kept with who
/// made it, and with the party and country the module named then: when the module names another party or country
/// (another provider, mail server, webhook address, file store), the declaration stops applying
/// (`declaration_stale`) until the tenant declares again.
#[endpoint(
    put,
    path = "/processors/{key}",
    permission = "compliance.privacy.manage",
    operation_id = "declare_compliance_processor",
    params(("key" = String, Path, description = "The processor, e.g. `ai.text`.")),
    request_body = DeclarationRequest,
    responses(
        (status = 200, description = "The processor with the declaration applied.", body = Data<ProcessorView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `compliance.privacy.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No module sends data to this processor now; code `compliance.processor_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid (country code, unknown exception, first transfer in the future, note too long or missing when overriding the module's country); every problem in `errors`.", body = Problem),
    )
)]
async fn declare_processor(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    ValidJson(input): ValidJson<DeclarationRequest>,
) -> Result<Data<ProcessorView>, Error> {
    let found = service
        .declare_processor(
            &tenant,
            &principal,
            &key,
            Declaration {
                country: input.country,
                exemption: input.exemption,
                first_transfer_at: input.first_transfer_at,
                note: input.note,
            },
        )
        .await?;
    Ok(Data { data: found })
}

/// Get a draft of the transfer impact assessment.
///
/// Requires `compliance.privacy.read`. The parts of the report (Vietnam: Form 09 of Decree 356/2025/ND-CP) the
/// server knows from its configuration: kinds of transfer, kinds of data, groups of people, recipients abroad and
/// when the filing is due. The tenant completes the rest (contracts, data protection staff, risk assessment) and has
/// a legal professional review it.
#[endpoint(
    get,
    path = "/transfer-assessment",
    permission = "compliance.privacy.read",
    operation_id = "get_compliance_transfer_assessment",
    responses(
        (status = 200, description = "The draft.", body = Data<TransferAssessment>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `compliance.privacy.read`; code `permission_denied`.", body = Problem),
    )
)]
async fn transfer_assessment(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<TransferAssessment>, Error> {
    Ok(Data { data: service.transfer_assessment(&tenant, &principal).await? })
}

/// List the recorded submissions of the transfer impact assessment.
///
/// Requires `compliance.privacy.read`. In the order they were recorded.
#[endpoint(
    get,
    path = "/transfer-filings",
    permission = "compliance.privacy.read",
    operation_id = "list_compliance_transfer_filings",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of filings.", body = Page<FilingView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `compliance.privacy.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; every problem in `errors`.", body = Problem),
    )
)]
async fn list_transfer_filings(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<FilingView>, Error> {
    principal.require(&PRIVACY_READ)?;
    service.list_filings(&tenant, &principal, &PageRequest::try_from(page)?).await
}

/// A submission of the transfer impact assessment to record.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = ComplianceTransferFilingRequest)]
pub(crate) struct FilingRequest {
    /// `initial` (the first submission, Form 01a / 01b) or `update` (Form 03a / 03b).
    pub kind: String,
    /// When it was submitted; not in the future.
    pub submitted_at: Timestamp,
    /// Reference the authority gave, if any (at most 200 characters).
    pub reference: Option<String>,
    /// Processors it covers, by key; leave it out for every processor that needs a filing now.
    pub processor_keys: Option<Vec<String>>,
    /// At most 2000 characters.
    pub note: Option<String>,
}

/// Record a submission of the transfer impact assessment.
///
/// Requires `compliance.privacy.manage`. The register then counts the named processors as filed until they change.
/// Records only; it submits nothing to the authority.
#[endpoint(
    post,
    path = "/transfer-filings",
    permission = "compliance.privacy.manage",
    operation_id = "record_compliance_transfer_filing",
    request_body = FilingRequest,
    responses(
        (status = 201, description = "The filing.", body = Data<FilingView>, headers(("Location" = String, description = "Path of the filing."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `compliance.privacy.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A value is invalid; every problem in `errors`.", body = Problem),
    )
)]
async fn record_transfer_filing(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<FilingRequest>,
) -> Result<Created<FilingView>, Error> {
    let saved = service
        .record_filing(
            &tenant,
            &principal,
            NewFiling {
                kind: input.kind,
                submitted_at: input.submitted_at,
                reference: input.reference,
                processor_keys: input.processor_keys,
                note: input.note,
            },
        )
        .await?;
    Ok(Created::new(format!("/compliance/transfer-filings/{}", saved.id), saved))
}

/// Get a recorded submission of the transfer impact assessment.
///
/// Requires `compliance.privacy.read`.
#[endpoint(
    get,
    path = "/transfer-filings/{id}",
    permission = "compliance.privacy.read",
    operation_id = "get_compliance_transfer_filing",
    params(("id" = Uuid, Path, description = "Id of the filing.")),
    responses(
        (status = 200, description = "The filing.", body = Data<FilingView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `compliance.privacy.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such filing; code `compliance.transfer_filing_not_found`.", body = Problem),
    )
)]
async fn get_transfer_filing(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<FilingView>, Error> {
    Ok(Data { data: service.filing(&tenant, &principal, id).await? })
}
