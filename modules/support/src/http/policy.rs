//! Chính sách hỗ trợ theo nút và báo cáo (bước 53 mục 3).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Path, Query, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::permissions::{SETTINGS_MANAGE, TICKETS_READ, TICKETS_REPLY};
use crate::policy::{Effective, Policy};
use crate::report::Summary;
use crate::service::SupportService;

/// The policy in force at a unit, and where it comes from.
#[derive(Debug, Serialize, Deserialize, Schema)]
#[schema(as = SupportPolicyInForce)]
pub(crate) struct PolicyResponse {
    /// The unit asked about.
    org_id: Uuid,
    /// The unit whose own policy applies; empty: the defaults.
    defined_at: Option<Uuid>,
    /// Time zone of the unit: its setting `organizations.timezone` (UTC when unset). Working hours and `holidays`
    /// are local to it; change it through the organization settings.
    timezone: String,
    #[serde(flatten)]
    policy: Policy,
}

impl PolicyResponse {
    fn new(org_id: Uuid, effective: Effective) -> Self {
        PolicyResponse {
            org_id,
            defined_at: effective.from,
            timezone: effective.policy.zone.name().to_owned(),
            policy: effective.policy,
        }
    }
}

/// A policy to set on a unit (every field; units below without their own policy inherit it).
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = SetSupportPolicyRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolicyRequest {
    #[serde(flatten)]
    policy: Policy,
}

/// Get the support policy in force at a unit.
///
/// Requires `support.tickets.reply` or `support.settings.manage` (staff need the categories and
/// response-time targets). Units without their own policy show the inherited one (`defined_at`).
#[endpoint(
    get,
    path = "/policies/{org_id}",
    permission = ["support.tickets.reply", "support.settings.manage"],
    operation_id = "get_support_policy",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "The unit.")),
    responses(
        (status = 200, description = "The policy in force.", body = Data<PolicyResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `support.tickets.reply`; code `permission_denied`. The unit is outside your scope; code `org_out_of_scope`.", body = Problem),
    )
)]
pub(crate) async fn get_policy(
    State(service): State<Arc<SupportService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org_id): Path<Uuid>,
) -> Result<Data<PolicyResponse>, Error> {
    if principal.may_attempt(&SETTINGS_MANAGE).is_err() {
        principal.may_attempt(&TICKETS_REPLY)?;
    }
    let effective = service.policy_for(&tenant, &principal, org_id).await?;
    Ok(Data { data: PolicyResponse::new(org_id, effective) })
}

/// Set the support policy of a unit.
///
/// Requires `support.settings.manage` at the unit. Every error of the policy is reported at once.
/// New tickets use it at once; open tickets keep their deadlines until their priority changes.
#[endpoint(
    put,
    path = "/policies/{org_id}",
    permission = "support.settings.manage",
    operation_id = "set_support_policy",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "The unit.")),
    request_body = PolicyRequest,
    responses(
        (status = 200, description = "The policy now in force.", body = Data<PolicyResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `support.settings.manage` (`permission_denied`), the unit is outside your scope (`org_out_of_scope`) or not active (`org_frozen`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn set_policy(
    State(service): State<Arc<SupportService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org_id): Path<Uuid>,
    ValidJson(input): ValidJson<PolicyRequest>,
) -> Result<Data<PolicyResponse>, Error> {
    principal.may_attempt(&SETTINGS_MANAGE)?;
    let effective = service.set_policy(&tenant, &principal, org_id, input.policy).await?;
    Ok(Data { data: PolicyResponse::new(org_id, effective) })
}

/// Remove the own support policy of a unit.
///
/// Requires `support.settings.manage` at the unit. The unit then inherits the policy of the units
/// above (or the defaults).
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/policies/{org_id}",
    approval = "agent", permission = "support.settings.manage",
    operation_id = "reset_support_policy",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "The unit.")),
    responses(
        (status = 200, description = "The policy now in force.", body = Data<PolicyResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `support.settings.manage` (`permission_denied`), the unit is outside your scope (`org_out_of_scope`) or not active (`org_frozen`).", body = Problem),
    )
)]
pub(crate) async fn reset_policy(
    State(service): State<Arc<SupportService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org_id): Path<Uuid>,
) -> Result<Data<PolicyResponse>, Error> {
    principal.may_attempt(&SETTINGS_MANAGE)?;
    let effective = service.reset_policy(&tenant, &principal, org_id).await?;
    Ok(Data { data: PolicyResponse::new(org_id, effective) })
}

/// The period and units of a report.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ReportQuery {
    /// Tickets created from this moment (included).
    from: Timestamp,
    /// … to this moment (excluded).
    to: Timestamp,
    /// Only this unit and the units below it.
    org_id: Option<Uuid>,
}

/// Support figures for a period.
///
/// Requires `support.tickets.read`; counts the tickets in your scope created in the period: how
/// many, how many solved and late, median minutes to the first answer and to solved, and the
/// average customer rating.
#[endpoint(
    get,
    path = "/reports/summary",
    permission = "support.tickets.read",
    operation_id = "support_report_summary",
    security(("bearer" = [])),
    params(ReportQuery),
    responses(
        (status = 200, description = "The figures.", body = Data<Summary>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `support.tickets.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "`to` is not after `from`; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn report_summary(
    State(service): State<Arc<SupportService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ReportQuery>,
) -> Result<Data<Summary>, Error> {
    principal.may_attempt(&TICKETS_READ)?;
    let summary = service.summary(&tenant, &principal, query.org_id, query.from, query.to).await?;
    Ok(Data { data: summary })
}
