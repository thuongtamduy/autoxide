//! Keeping the lease of a run (a move, a split / merge) while a step works.

use std::convert::Infallible;
use std::time::Duration;

use sea_orm::ConnectionTrait;
use tokio::time::Instant;

use crate::error::Error;
use crate::job::JobContext;

const JOB_RUNNER: &str = "job-";

/// Who runs a move, a split or a merge for job `job` (the holder of its lease).
pub(in crate::data::tenancy) fn job_runner(job: &JobContext) -> String {
    format!("{JOB_RUNNER}{}", job.id)
}

/// When `runner` is a background job ([`job_runner`]), its worker holds the job for a full term from now. Called at the
/// end of a long transaction on the control database, whose queue the job is in.
pub(in crate::data::tenancy) async fn extend_claim<C: ConnectionTrait>(
    transaction: &C,
    runner: &str,
) -> Result<(), Error> {
    match runner.strip_prefix(JOB_RUNNER).and_then(|id| id.parse().ok()) {
        Some(id) => crate::job::extend_claim(transaction, id).await,
        None => Ok(()),
    }
}

/// Runs `work`, calling `renew` every `every` until it finishes. The renewals are part of the same future: dropping it
/// (the job that runs the step ran out of time, the request was cut off) ends them too, so the lease of a run nobody
/// works on lapses by itself and another party can resume or stop the run.
//
// Không `tokio::spawn`: task tách riêng sống tiếp khi future của bước bị drop và gia hạn mãi. Cũng không trả lease ngay
// lúc drop: transaction đang dở của bước có thể chưa rollback xong, bên khác phải chờ hết hạn lease.
pub(in crate::data::tenancy) async fn renewing<T, Renew, Renewed>(
    every: Duration,
    renew: Renew,
    work: impl Future<Output = T>,
) -> T
where
    Renew: FnMut() -> Renewed,
    Renewed: Future<Output = ()>,
{
    tokio::select! {
        biased;
        outcome = work => outcome,
        never = forever(every, renew) => match never {},
    }
}

/// Paces a check in a loop of short writes: due at the first one, then once every ten seconds, well inside a lease.
#[derive(Default)]
pub(in crate::data::tenancy) struct Paced(Option<Instant>);

impl Paced {
    pub(in crate::data::tenancy) fn due(&mut self) -> bool {
        let due = self.0.is_none_or(|last| last.elapsed() >= Duration::from_secs(10));
        if due {
            self.0 = Some(Instant::now());
        }
        due
    }
}

async fn forever<Renewed: Future<Output = ()>>(
    every: Duration,
    mut renew: impl FnMut() -> Renewed,
) -> Infallible {
    loop {
        tokio::time::sleep(every).await;
        renew().await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    // Việc bị bỏ giữa chừng (job hết giờ: worker drop future của nó) thì không còn ai giữ bộ gia hạn.
    #[tokio::test]
    async fn dropping_the_work_ends_the_renewals() {
        let renewals = Arc::new(AtomicUsize::new(0));
        let seen = renewals.clone();
        let counted = renewals.clone();
        let renew = move || {
            counted.fetch_add(1, Ordering::SeqCst);
            std::future::ready(())
        };
        let held = renewing(Duration::from_millis(1), renew, std::future::pending::<()>());
        // Đợi tới khi đã gia hạn vài lần rồi drop future đang chạy.
        tokio::select! {
            () = held => {}
            () = async {
                while seen.load(Ordering::SeqCst) < 3 {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        drop(seen);
        assert_eq!(Arc::strong_count(&renewals), 1, "something still renews the lease");
    }

    #[tokio::test]
    async fn the_outcome_of_the_work_is_returned() {
        let done = renewing(Duration::from_secs(60), || std::future::ready(()), async { 7 }).await;
        assert_eq!(done, 7);
    }
}
