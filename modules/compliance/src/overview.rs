//! Tổng quan tuân thủ (đề bài giao diện): số việc đang chờ theo từng khu vực, cho màn đầu của
//! mục Tuân thủ. Mỗi khu vực chỉ có khi người gọi có quyền đọc khu vực đó; khu vực khác là `null`.
//! Mỗi số là một câu `COUNT` theo index của bảng.

use autoxide_kernel::http::{Routes, Schema, State, endpoint};
use autoxide_kernel::routes;
use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{case, incident, kyc_profile, subject_request, website};
use crate::permissions::{CASES_READ, INCIDENTS_MANAGE, KYC_READ, LEGAL_READ, PRIVACY_MANAGE};
use crate::service::{ComplianceService, now};

/// Identity verification waiting for someone.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceOverviewKyc)]
pub(crate) struct KycCounts {
    /// Profiles `pending`: waiting for the provider or for a review.
    pending: u64,
    /// Profiles `needs_info`: waiting for the person to send more.
    needs_info: u64,
}

/// Websites and apps to declare to the Ministry of Industry and Trade.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceOverviewWebsites)]
pub(crate) struct WebsiteCounts {
    /// `not_submitted` or `needs_supplement`: you have something to send.
    to_submit: u64,
    /// `submitted`: waiting for the ministry.
    awaiting_authority: u64,
}

/// Personal data incidents.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceOverviewIncidents)]
pub(crate) struct IncidentCounts {
    /// Not `closed`.
    open: u64,
    /// `open` or `contained` and past the time to report to the authority.
    report_overdue: u64,
}

/// Complaints and infringement reports.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceOverviewCases)]
pub(crate) struct CaseCounts {
    /// Not yet decided, closed or withdrawn (spam held aside not counted).
    open: u64,
    /// Open and past the time to decide.
    overdue: u64,
    /// Held by the anti-spam checks, waiting for a look.
    held: u64,
}

/// Requests of data subjects (access, erasure…).
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceOverviewSubjectRequests)]
pub(crate) struct SubjectRequestCounts {
    /// `received` or `in_progress`.
    open: u64,
    /// Open and past the legal deadline.
    overdue: u64,
}

/// Work waiting in each compliance area. An area is `null` when you may not read it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceOverview)]
pub(crate) struct Overview {
    /// Needs `compliance.kyc.read`.
    kyc: Option<KycCounts>,
    /// Needs `compliance.legal.read`; counts the websites of the units in your scope.
    websites: Option<WebsiteCounts>,
    /// Needs `compliance.incidents.manage`.
    incidents: Option<IncidentCounts>,
    /// Needs `compliance.cases.read`.
    cases: Option<CaseCounts>,
    /// Needs `compliance.privacy.manage`.
    subject_requests: Option<SubjectRequestCounts>,
}

impl ComplianceService {
    pub(crate) async fn overview(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Overview, Error> {
        let read = tenant.db().read();
        let at = now();
        let may = |permission: &Permission| principal.has(permission);
        let strings =
            |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();

        let kyc = if may(&KYC_READ) {
            let count = async |status: &str| -> Result<u64, Error> {
                let found = read
                    .find::<kyc_profile::Model>()
                    .filter(kyc_profile::Model::STATUS.eq(status.to_owned()))
                    .count()
                    .await?;
                Ok(found.unsigned_abs())
            };
            Some(KycCounts {
                pending: count("pending").await?,
                needs_info: count("needs_info").await?,
            })
        } else {
            None
        };
        let websites = if may(&LEGAL_READ) {
            let no_owner = None::<Col<website::Model, Uuid>>;
            let scope = principal.scope(&LEGAL_READ, website::Model::ORG_ID, no_owner)?;
            // Hai `filter` nối bằng AND: phạm vi của người gọi VÀ trạng thái.
            let count = async |statuses: &[&str]| -> Result<u64, Error> {
                let found = read
                    .find::<website::Model>()
                    .filter(scope.clone())
                    .filter(website::Model::MOIT_STATUS.is_in(strings(statuses)))
                    .count()
                    .await?;
                Ok(found.unsigned_abs())
            };
            Some(WebsiteCounts {
                to_submit: count(&["not_submitted", "needs_supplement"]).await?,
                awaiting_authority: count(&["submitted"]).await?,
            })
        } else {
            None
        };
        let incidents = if may(&INCIDENTS_MANAGE) {
            let open = read
                .find::<incident::Model>()
                .filter(incident::Model::STATUS.ne("closed".to_owned()))
                .count()
                .await?
                .unsigned_abs();
            let report_overdue = read
                .find::<incident::Model>()
                .filter(incident::Model::STATUS.is_in(strings(&["open", "contained"])))
                .filter(incident::Model::REPORT_DUE_AT.lt(at))
                .count()
                .await?
                .unsigned_abs();
            Some(IncidentCounts { open, report_overdue })
        } else {
            None
        };
        let cases = if may(&CASES_READ) {
            let open = || {
                read.find::<case::Model>()
                    .filter(!case::Model::STATUS.is_in(strings(&[
                        "decided",
                        "closed",
                        "withdrawn",
                    ])))
                    .filter(case::Model::SPAM_REASON.is_null())
            };
            let held = read
                .find::<case::Model>()
                .filter(case::Model::STATUS.eq("received".to_owned()))
                .filter(case::Model::SPAM_REASON.is_not_null())
                .count()
                .await?
                .unsigned_abs();
            Some(CaseCounts {
                open: open().count().await?.unsigned_abs(),
                overdue: open().filter(case::Model::DECIDE_BY.lt(at)).count().await?.unsigned_abs(),
                held,
            })
        } else {
            None
        };
        let subject_requests = if may(&PRIVACY_MANAGE) {
            let open = || {
                read.find::<subject_request::Model>().filter(
                    subject_request::Model::STATUS.is_in(strings(&["received", "in_progress"])),
                )
            };
            Some(SubjectRequestCounts {
                open: open().count().await?.unsigned_abs(),
                overdue: open()
                    .filter(crate::subject_requests::overdue_condition(at))
                    .count()
                    .await?
                    .unsigned_abs(),
            })
        } else {
            None
        };
        Ok(Overview { kyc, websites, incidents, cases, subject_requests })
    }
}

/// Work waiting in each compliance area.
///
/// Any signed-in user; each area is filled only for the people who may read it (the permission is
/// named on the area) and is `null` otherwise. For the first screen of the compliance section:
/// identity checks to review, websites to declare, incidents to report, complaints to decide and
/// data subject requests to answer — with how many are past their deadline.
#[endpoint(
    get,
    path = "/overview",
    signed_in,
    operation_id = "compliance_overview",
    responses(
        (status = 200, description = "The counts.", body = Data<Overview>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn overview(
    State(service): State<Arc<ComplianceService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<Overview>, Error> {
    Ok(Data { data: service.overview(&tenant, &principal).await? })
}

pub(crate) fn routes() -> Routes<Arc<ComplianceService>> {
    routes![overview,]
}
