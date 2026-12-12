//! MCP tools of the dead-letter queue: they call exactly the [`DeadLetter`] functions the REST handlers call, with
//! the same checks and the same paging parameters.

use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{DeadLetter, DeliveryFilter};
use crate::access::Principal;
use crate::http::Validate;
use crate::job::runs::{JOBS_MANAGE, JOBS_READ};
use crate::mcp::{PageInput, Tool};
use crate::tenancy::TenantContext;

/// Which failed jobs, and which page.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDeadJobsInput {
    /// The module whose job queue to read, e.g. `mail`.
    module: String,
    /// Only this kind of job, e.g. `mail.send`.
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

/// Which failed job.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeadJobRef {
    /// The module whose queue holds the job, e.g. `mail`.
    module: String,
    /// Id of the job.
    id: Uuid,
}

/// Which failed event deliveries, and which page.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDeadDeliveriesInput {
    /// Only events emitted by this module, e.g. `notes`.
    #[serde(default)]
    module: Option<String>,
    /// Only deliveries to this subscribing module, e.g. `audit`.
    #[serde(default)]
    subscriber: Option<String>,
    /// Maximum number of deliveries to return, 1 to 200. Defaults to 50.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    #[serde(default)]
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    #[serde(default)]
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching deliveries) on the first page.
    #[serde(default)]
    count: Option<bool>,
}

/// Which failed event delivery.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeadDeliveryRef {
    /// Id of the failed delivery.
    id: Uuid,
}

/// The MCP tools `kernel.list_dead_jobs`, `kernel.retry_dead_job`, `kernel.list_dead_event_deliveries` and
/// `kernel.retry_dead_event_delivery`.
pub(crate) fn tools(dead_letter: DeadLetter) -> Vec<Tool> {
    let (jobs, retry_job, deliveries, retry_delivery) =
        (dead_letter.clone(), dead_letter.clone(), dead_letter.clone(), dead_letter);
    vec![
        Tool::new(
            "list_dead_jobs",
            "List the jobs of one module's queue that failed for good (the dead-letter queue), newest first, \
             with the error of their last run. Fix the cause, then queue them again with `retry_dead_job`.",
            move |tenant: TenantContext, principal: Principal, input: ListDeadJobsInput| {
                let jobs = jobs.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page();
                    jobs.jobs(&tenant, &principal, Some(&input.module), input.kind.as_deref(), page)
                        .await
                }
            },
        )
        .requires(JOBS_READ)
        .read_only(),
        Tool::new(
            "retry_dead_job",
            "Queue a job that failed for good again, as new (attempts start again). Fix what made it fail \
             first; the retry is recorded in the audit log.",
            move |tenant: TenantContext, principal: Principal, input: DeadJobRef| {
                let retry_job = retry_job.clone();
                async move { retry_job.retry_job(&tenant, &principal, &input.module, input.id).await }
            },
        )
        .requires(JOBS_MANAGE)
        .open_world(),
        Tool::new(
            "list_dead_event_deliveries",
            "List the events that one subscribing module never got because its handler kept failing (the \
             dead-letter queue of events), newest first, with the last error. Fix the cause, then queue each \
             again with `retry_dead_event_delivery`.",
            move |tenant: TenantContext, principal: Principal, input: ListDeadDeliveriesInput| {
                let deliveries = deliveries.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page();
                    let filter =
                        DeliveryFilter { module: input.module, subscriber: input.subscriber };
                    deliveries.deliveries(&tenant, &principal, &filter, page).await
                }
            },
        )
        .requires(JOBS_READ)
        .read_only(),
        Tool::new(
            "retry_dead_event_delivery",
            "Deliver an event that failed for good to its one subscribing module again, from the first attempt. \
             Fix what made it fail first; the retry is recorded in the audit log.",
            move |tenant: TenantContext, principal: Principal, input: DeadDeliveryRef| {
                let retry_delivery = retry_delivery.clone();
                async move { retry_delivery.retry_delivery(&tenant, &principal, input.id).await }
            },
        )
        .requires(JOBS_MANAGE)
        .open_world(),
    ]
}
