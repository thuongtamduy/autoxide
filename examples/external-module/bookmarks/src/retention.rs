//! The daily job that deletes bookmarks older than `ACME_BOOKMARKS_RETENTION_DAYS`.
//!
//! A schedule puts one job a day into the queue of every database; the worker of `acme serve`
//! (or of a process with `AUTOXIDE_PROCESS_ROLE=worker`) runs it. A job that fails is retried
//! with backoff, so it must be safe to run again.

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_kernel::time::{Duration, Timestamp};

use crate::entity::Bookmark;

/// The job kind, also the name of the schedule: `<module>.<work>`.
pub(crate) const CLEANUP: &str = "bookmarks.cleanup";

/// Why the job leaves the tenant filter: declared in the manifest (`Manifest::cross_tenant`), so the
/// kernel refuses any other reason and every module's list of cross-tenant reasons is in one place.
pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "bookmarks.retention",
    "Delete the bookmarks of every tenant past the retention period.",
);

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEANUP, CLEANUP, std::time::Duration::from_secs(24 * 3600))
}

pub(crate) struct Cleanup {
    /// 0: keep bookmarks until their owner deletes them.
    retention_days: u32,
}

impl Cleanup {
    pub(crate) fn new(retention_days: u32) -> Self {
        Cleanup { retention_days }
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        if self.retention_days == 0 {
            return Ok(());
        }
        let cutoff = Timestamp::now() - Duration::from_days(i64::from(self.retention_days));
        // The job of a database deletes the old bookmarks of EVERY tenant in it: the setting is one
        // for the whole installation. `sweep_all_tenants` is the one way for a job to leave the
        // tenant filter, with a reason the module declares. The sweep uses the index
        // `…_created_sweep_idx`.
        let sweep = job.sweep_all_tenants(&SWEEP)?;
        let transaction = sweep.begin_write().await?;
        let removed =
            transaction.delete::<Bookmark>().filter(Bookmark::CREATED_AT.lt(cutoff)).exec().await?;
        transaction.commit().await?;
        tracing::info!(removed, "old bookmarks removed");
        Ok(())
    }
}
