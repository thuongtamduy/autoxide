//! Sổ sự cố lộ lọt dữ liệu cá nhân.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Path, Query, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::BreachResponse;
use crate::breaches::{BreachChanges, BreachInput, NotificationInput};
use crate::permissions::{BREACHES_MANAGE, BREACHES_READ};
use crate::service::PrivacyService;

/// A personal data breach: what the notification to the authority must say (Decree 356/2025/ND-CP, Article 28).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BreachRequest {
    /// 1 to 200 characters.
    pub title: String,
    /// What happened: time, place, acts, organizations or people involved; 1 to 20000 characters.
    pub description: String,
    /// `low`, `medium`, `high` or `critical`.
    #[schema(example = "high")]
    pub severity: String,
    /// Kinds of personal data concerned.
    #[serde(default)]
    pub data_kinds: Vec<String>,
    /// Sensitive personal data is concerned.
    #[serde(default)]
    pub sensitive: bool,
    /// Location or biometric data is concerned: the subjects must be notified within the legal deadline too.
    #[serde(default)]
    pub special_data: bool,
    /// How many people are affected, when known.
    pub subjects_affected: Option<i64>,
    /// How many records are affected, when known.
    pub records_affected: Option<i64>,
    /// When it happened, when known; not after `detected_at`.
    pub occurred_at: Option<Timestamp>,
    /// When it was found (deadlines count from it); default now. Not in the future, not more than a year ago.
    pub detected_at: Option<Timestamp>,
    /// Possible consequences and harm.
    #[serde(default)]
    pub consequences: String,
    /// Measures taken to stop it and limit the harm.
    #[serde(default)]
    pub measures: String,
    /// Contact of the personal data protection staff; 1 to 500 characters.
    pub contact: String,
}

impl From<BreachRequest> for BreachInput {
    fn from(input: BreachRequest) -> Self {
        BreachInput {
            title: input.title,
            description: input.description,
            severity: input.severity,
            data_kinds: input.data_kinds,
            sensitive: input.sensitive,
            special_data: input.special_data,
            subjects_affected: input.subjects_affected,
            records_affected: input.records_affected,
            occurred_at: input.occurred_at,
            detected_at: input.detected_at,
            consequences: input.consequences,
            measures: input.measures,
            contact: input.contact,
        }
    }
}

/// Changes to an open breach record; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateBreachBody {
    pub title: Option<String>,
    pub description: Option<String>,
    pub severity: Option<String>,
    pub data_kinds: Option<Vec<String>>,
    pub sensitive: Option<bool>,
    pub special_data: Option<bool>,
    pub subjects_affected: Option<i64>,
    pub records_affected: Option<i64>,
    pub consequences: Option<String>,
    pub measures: Option<String>,
    pub contact: Option<String>,
    /// `open`, `contained` or `closed`. Closing needs every required notification and the confirmation report
    /// recorded first.
    pub status: Option<String>,
    /// Number or code of the report confirming the breach, which the controller must draw up (Law 91/2025/QH15
    /// Article 23 clause 2); 1 to 200 characters, given with `confirmed_at`.
    #[schema(example = "BB-2026-014")]
    pub confirmation_reference: Option<String>,
    /// When that report was drawn up; not in the future, not before `detected_at`.
    pub confirmed_at: Option<Timestamp>,
}

/// A notification that was sent.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BreachNotificationRequest {
    /// `authority` (the personal data protection authority) or `subjects` (the people affected).
    #[schema(example = "authority")]
    pub target: String,
    /// When it was sent; default now.
    pub notified_at: Option<Timestamp>,
    /// For `authority`: the receipt or file number, up to 200 characters.
    pub reference: Option<String>,
    /// For `subjects` (required): `individual` (sent to each person) or `public` (published, when not everyone
    /// could be reached in time). After `public`, record `individual` too once each person is notified: the breach
    /// cannot be closed before.
    pub method: Option<String>,
}

/// Which breaches to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct BreachesFilter {
    /// `open`, `contained` or `closed`.
    #[param(example = "open")]
    pub status: Option<String>,
}

/// Record a personal data breach.
///
/// The server sets the deadline to notify the authority (`authority_due_at`) and, when location or biometric data
/// is concerned, the subjects (`subjects_due_at`), from the rules in force on `detected_at`. Requires
/// `privacy.breaches.manage` for the whole tenant.
#[endpoint(
    post,
    path = "/breaches",
    permission = "privacy.breaches.manage",
    request_body = BreachRequest,
    responses(
        (status = 201, description = "Recorded.", body = Data<BreachResponse>),
        (status = 403, description = "Missing permission `privacy.breaches.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn record_breach(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<BreachRequest>,
) -> Result<Created<BreachResponse>, Error> {
    principal.require(&BREACHES_MANAGE)?;
    let breach = service.record_breach(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/privacy/breaches/{}", breach.id), breach.into()))
}

/// List the personal data breaches.
///
/// Requires `privacy.breaches.read` for the whole tenant. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/breaches",
    permission = "privacy.breaches.read",
    params(PageQuery, BreachesFilter),
    responses(
        (status = 200, description = "One page of breaches.", body = Page<BreachResponse>),
        (status = 403, description = "Missing permission `privacy.breaches.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "`status` or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_breaches(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
    Query(filter): Query<BreachesFilter>,
) -> Result<Page<BreachResponse>, Error> {
    principal.require(&BREACHES_READ)?;
    let request = PageRequest::try_from(query)?;
    let page = service.list_breaches(&tenant, &principal, filter.status, &request).await?;
    Ok(page.map(BreachResponse::from))
}

/// Get a personal data breach.
///
/// Requires `privacy.breaches.read` for the whole tenant.
#[endpoint(
    get,
    path = "/breaches/{id}",
    permission = "privacy.breaches.read",
    params(("id" = Uuid, Path, description = "Id of the breach.")),
    responses(
        (status = 200, description = "The breach.", body = Data<BreachResponse>),
        (status = 403, description = "Missing permission `privacy.breaches.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No breach with this id; code `privacy.breach_not_found`.", body = Problem),
    )
)]
pub(super) async fn get_breach(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<BreachResponse>, Error> {
    principal.require(&BREACHES_READ)?;
    let breach = service.get_breach(&tenant, &principal, id).await?;
    Ok(Data { data: breach.into() })
}

/// Update a breach record, or contain or close it.
///
/// Requires `privacy.breaches.manage` for the whole tenant. A closed record cannot change.
#[endpoint(
    patch,
    path = "/breaches/{id}",
    permission = "privacy.breaches.manage",
    params(("id" = Uuid, Path, description = "Id of the breach.")),
    request_body = UpdateBreachBody,
    responses(
        (status = 200, description = "The breach after the change.", body = Data<BreachResponse>),
        (status = 403, description = "Missing permission `privacy.breaches.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No breach with this id; code `privacy.breach_not_found`.", body = Problem),
        (status = 409, description = "Closed (`privacy.breach_closed`), or closing before the required notifications (`privacy.breach_notification_pending`) or the confirmation report (`privacy.breach_confirmation_missing`) are recorded.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn update_breach(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<UpdateBreachBody>,
) -> Result<Data<BreachResponse>, Error> {
    principal.require(&BREACHES_MANAGE)?;
    let changes = BreachChanges {
        title: input.title,
        description: input.description,
        severity: input.severity,
        data_kinds: input.data_kinds,
        sensitive: input.sensitive,
        special_data: input.special_data,
        subjects_affected: input.subjects_affected,
        records_affected: input.records_affected,
        consequences: input.consequences,
        measures: input.measures,
        contact: input.contact,
        status: input.status,
        confirmation_reference: input.confirmation_reference,
        confirmed_at: input.confirmed_at,
    };
    let breach = service.update_breach(&tenant, &principal, id, changes).await?;
    Ok(Data { data: breach.into() })
}

/// Record that the authority or the subjects were notified of a breach.
///
/// Each target is recorded once; for the subjects, a public notice is followed by one `individual` notice when each
/// person is reached. Requires `privacy.breaches.manage` for the whole tenant.
#[endpoint(
    post,
    path = "/breaches/{id}/notifications",
    permission = "privacy.breaches.manage",
    params(("id" = Uuid, Path, description = "Id of the breach.")),
    request_body = BreachNotificationRequest,
    responses(
        (status = 200, description = "The breach with the notification recorded.", body = Data<BreachResponse>),
        (status = 403, description = "Missing permission `privacy.breaches.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No breach with this id; code `privacy.breach_not_found`.", body = Problem),
        (status = 409, description = "The record is closed (`privacy.breach_closed`), or this notification is already recorded (`privacy.breach_already_notified`).", body = Problem),
        (status = 422, description = "A value is invalid, or `notified_at` is before `detected_at` or before the public notice; see `errors`.", body = Problem),
    )
)]
pub(super) async fn record_breach_notification(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<BreachNotificationRequest>,
) -> Result<Data<BreachResponse>, Error> {
    principal.require(&BREACHES_MANAGE)?;
    let notification = NotificationInput {
        target: input.target,
        notified_at: input.notified_at,
        reference: input.reference,
        method: input.method,
    };
    let breach = service.record_notification(&tenant, &principal, id, notification).await?;
    Ok(Data { data: breach.into() })
}
