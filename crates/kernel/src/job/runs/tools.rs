//! MCP tools of tracked jobs: they call exactly the [`JobRuns`] functions the REST handlers call, with the same
//! checks and the same paging parameters.

use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::service::{JobFilter, JobRuns};
use crate::access::Principal;
use crate::http::Validate;
use crate::mcp::{PageInput, Tool};
use crate::tenancy::TenantContext;

/// Which jobs, and which page.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListJobsInput {
    /// Only `queued`, `running`, `succeeded` or `failed` jobs.
    #[serde(default)]
    status: Option<String>,
    /// Only this kind of job, e.g. `forms.export`.
    #[serde(default)]
    kind: Option<String>,
    /// Maximum number of jobs to return, 1 to 200. Defaults to 50.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    #[serde(default)]
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    #[serde(default)]
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching jobs) on the first page.
    #[serde(default)]
    count: Option<bool>,
}

/// Which job.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobRef {
    /// Id of the job.
    id: Uuid,
}

/// The MCP tools `kernel.list_jobs`, `kernel.get_job` and `kernel.retry_job`.
pub(crate) fn tools(runs: JobRuns) -> Vec<Tool> {
    let (list, get, retry) = (runs.clone(), runs.clone(), runs);
    vec![
        Tool::new(
            "list_jobs",
            "List tracked background jobs (imports, exports, rebuilds…), newest first: the ones you started, or \
             every one of your tenant with `kernel.jobs.read`. Filter by `status` (`queued`, `running`, \
             `succeeded`, `failed`) or `kind`.",
            move |tenant: TenantContext, principal: Principal, input: ListJobsInput| {
                let list = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page();
                    let filter = JobFilter { status: input.status, kind: input.kind };
                    list.list(&tenant, &principal, &filter, page).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_job",
            "Get a tracked background job: its status, progress, result, and the error when it failed.",
            move |tenant: TenantContext, principal: Principal, input: JobRef| {
                let get = get.clone();
                async move { get.get(&tenant, &principal, input.id).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "retry_job",
            "Run a tracked background job that failed for good again, as new (needs `kernel.jobs.manage`). \
             Fix what made it fail first; the retry is recorded in the audit log.",
            move |tenant: TenantContext, principal: Principal, input: JobRef| {
                let retry = retry.clone();
                async move { retry.retry(&tenant, &principal, input.id).await }
            },
        )
        .requires(super::JOBS_MANAGE)
        .open_world(),
    ]
}
