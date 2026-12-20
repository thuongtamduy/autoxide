//! REST handlers of the dead-letter queue under `/api/v1/kernel/dead-letter`: take the input, call [`DeadLetter`],
//! return the envelope. The MCP tools (`tools.rs`) call the same functions.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{DeadDeliveryView, DeadJobView, DeadLetter, DeliveryFilter, RequeuedJob};
use crate::access::Principal;
use crate::error::Error;
use crate::job::runs::{JOBS_MANAGE, JOBS_READ};
use crate::pagination::{Page, PageQuery, PageRequest};
use crate::response::{Data, Problem};
use crate::tenancy::TenantContext;

/// Which failed jobs.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeadJobsQuery {
    /// The module whose job queue to read, e.g. `mail` (required).
    module: Option<String>,
    /// Only this kind of job, e.g. `mail.send`.
    kind: Option<String>,
}

/// Which failed event deliveries.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeadDeliveriesQuery {
    /// Only events emitted by this module, e.g. `notes`.
    module: Option<String>,
    /// Only deliveries to this subscribing module, e.g. `audit`.
    subscriber: Option<String>,
}

pub(crate) fn routes(dead_letter: DeadLetter) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_dead_jobs))
        .routes(routes!(retry_dead_job))
        .routes(routes!(list_dead_event_deliveries))
        .routes(routes!(retry_dead_event_delivery))
        .with_state(Arc::new(dead_letter))
}

/// List the jobs of a module that failed for good.
///
/// Requires `kernel.jobs.read`. The dead-letter queue of one module's job queue in your tenant: jobs
/// that ran out of attempts, with the error of their last run. Fix the cause, then queue them again
/// with `POST /kernel/dead-letter/jobs/{module}/{id}/retry`. Newest first unless `order=asc`; paged
/// with `limit` / `cursor`. Jobs hidden from the tenant's staff (mail with a private recipient) are left out,
/// so the list can be shorter than what operators see with `autoxide jobs failed`.
#[utoipa::path(
    get,
    path = "/dead-letter/jobs",
    extensions(("x-permissions" = json!(["kernel.jobs.read"]))),
    operation_id = "list_dead_jobs",
    security(("bearer" = [])),
    params(DeadJobsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of failed jobs, newest first.", body = Page<DeadJobView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.jobs.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "`module` is missing or has no job queue, or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_dead_jobs(
    State(dead_letter): State<Arc<DeadLetter>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<DeadJobsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<DeadJobView>, Error> {
    principal.require(&JOBS_READ)?;
    let page = PageRequest::try_from(page);
    dead_letter
        .jobs(&tenant, &principal, query.module.as_deref(), query.kind.as_deref(), page)
        .await
}

/// Queue a failed job again.
///
/// Requires `kernel.jobs.manage`. Puts a job that failed for good back in its module's queue, as
/// new (attempts start again); a tracked job (`GET /kernel/jobs/{id}`) goes back to `queued`. Fix
/// what made it fail first. The retry is recorded in the audit log (event `kernel.job_retried`).
#[utoipa::path(
    post,
    path = "/dead-letter/jobs/{module}/{id}/retry",
    extensions(("x-permissions" = json!(["kernel.jobs.manage"]))),
    operation_id = "retry_dead_job",
    security(("bearer" = [])),
    params(
        ("module" = String, Path, description = "The module whose queue holds the job, e.g. `mail`."),
        ("id" = Uuid, Path, description = "Id of the job."),
    ),
    responses(
        (status = 200, description = "The job, queued again.", body = Data<RequeuedJob>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.jobs.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "The module has no job with this id that failed for good; code `kernel.dead_job_not_found`.", body = Problem),
        (status = 409, description = "Someone queued the job again at the same moment; code `kernel.job_not_failed`.", body = Problem),
    )
)]
async fn retry_dead_job(
    State(dead_letter): State<Arc<DeadLetter>>,
    tenant: TenantContext,
    principal: Principal,
    Path((module, id)): Path<(String, Uuid)>,
) -> Result<Data<RequeuedJob>, Error> {
    Ok(Data { data: dead_letter.retry_job(&tenant, &principal, &module, id).await? })
}

/// List the event deliveries that failed for good.
///
/// Requires `kernel.jobs.read`. Each item is one event of your tenant that one subscribing module
/// never got (its handler kept failing), with the error of the last attempt; the other
/// subscribers got it. Fix the cause, then queue it again with
/// `POST /kernel/dead-letter/events/{id}/retry`. Newest first unless `order=asc`; paged with
/// `limit` / `cursor`.
#[utoipa::path(
    get,
    path = "/dead-letter/events",
    extensions(("x-permissions" = json!(["kernel.jobs.read"]))),
    operation_id = "list_dead_event_deliveries",
    security(("bearer" = [])),
    params(DeadDeliveriesQuery, PageQuery),
    responses(
        (status = 200, description = "One page of failed deliveries, newest first.", body = Page<DeadDeliveryView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.jobs.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_dead_event_deliveries(
    State(dead_letter): State<Arc<DeadLetter>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<DeadDeliveriesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<DeadDeliveryView>, Error> {
    principal.require(&JOBS_READ)?;
    let page = PageRequest::try_from(page);
    let filter = DeliveryFilter { module: query.module, subscriber: query.subscriber };
    dead_letter.deliveries(&tenant, &principal, &filter, page).await
}

/// Queue a failed event delivery again.
///
/// Requires `kernel.jobs.manage`. Delivers the event to that one subscribing module again, from
/// its first attempt; the other subscribers are not called. Fix what made it fail first. The
/// retry is recorded in the audit log (event `kernel.event_delivery_retried`).
#[utoipa::path(
    post,
    path = "/dead-letter/events/{id}/retry",
    extensions(("x-permissions" = json!(["kernel.jobs.manage"]))),
    operation_id = "retry_dead_event_delivery",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the failed delivery.")),
    responses(
        (status = 200, description = "The delivery, queued again.", body = Data<DeadDeliveryView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.jobs.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No failed delivery with this id; code `kernel.dead_delivery_not_found`.", body = Problem),
    )
)]
async fn retry_dead_event_delivery(
    State(dead_letter): State<Arc<DeadLetter>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<DeadDeliveryView>, Error> {
    principal.require(&JOBS_MANAGE)?;
    Ok(Data { data: dead_letter.retry_delivery(&tenant, &principal, id).await? })
}
