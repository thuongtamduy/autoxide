//! REST handlers of tracked jobs under `/api/v1/kernel/jobs`: take the input, call [`JobRuns`], return the envelope.
//! The MCP tools (`tools.rs`) call the same functions.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::JobRunView;
use super::service::{JobFilter, JobRuns};
use crate::access::Principal;
use crate::error::Error;
use crate::pagination::{Page, PageQuery, PageRequest};
use crate::response::{Data, Problem};
use crate::tenancy::TenantContext;

/// Which jobs.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct JobsQuery {
    /// Only `queued`, `running`, `succeeded` or `failed` jobs.
    status: Option<String>,
    /// Only this kind of job, e.g. `forms.export`.
    kind: Option<String>,
}

pub(crate) fn routes(runs: JobRuns) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_jobs))
        .routes(routes!(get_job))
        .routes(routes!(retry_job))
        .with_state(Arc::new(runs))
}

/// List background jobs.
///
/// Any signed-in user sees the jobs they started (imports, rebuilds…); with
/// `kernel.jobs.read`, every tracked job of the tenant. Newest first unless `order=asc`; paged
/// with `limit` / `cursor`.
#[utoipa::path(
    get,
    path = "/jobs",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_jobs",
    security(("bearer" = [])),
    params(JobsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of jobs, newest first.", body = Page<JobRunView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_jobs(
    State(runs): State<Arc<JobRuns>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<JobsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<JobRunView>, Error> {
    let filter = JobFilter { status: query.status, kind: query.kind };
    runs.list(&tenant, &principal, &filter, PageRequest::try_from(page)).await
}

/// Get a background job.
///
/// Your own job, or any tracked job of the tenant with `kernel.jobs.read`: its status, progress
/// and result.
#[utoipa::path(
    get,
    path = "/jobs/{id}",
    extensions(("x-permissions" = json!([]))),
    operation_id = "get_job",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the job.")),
    responses(
        (status = 200, description = "The job.", body = Data<JobRunView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "No such job, or not yours; code `kernel.job_not_found`.", body = Problem),
    )
)]
async fn get_job(
    State(runs): State<Arc<JobRuns>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<JobRunView>, Error> {
    Ok(Data { data: runs.get(&tenant, &principal, id).await? })
}

/// Run a failed background job again.
///
/// Requires `kernel.jobs.manage`. Puts a job that failed for good back in the queue, as new; the
/// retry is recorded in the audit log (event `kernel.job_retried`).
#[utoipa::path(
    post,
    path = "/jobs/{id}/retry",
    extensions(("x-permissions" = json!(["kernel.jobs.manage"]))),
    operation_id = "retry_job",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the job.")),
    responses(
        (status = 200, description = "The job, queued again.", body = Data<JobRunView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.jobs.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such job; code `kernel.job_not_found`.", body = Problem),
        (status = 409, description = "The job has not failed; code `kernel.job_not_failed`.", body = Problem),
    )
)]
async fn retry_job(
    State(runs): State<Arc<JobRuns>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<JobRunView>, Error> {
    Ok(Data { data: runs.retry(&tenant, &principal, id).await? })
}
