//! Keeping the lease of a run (a move, a split / merge) while a step works.

use std::time::Duration;

use jiff::SignedDuration;
use sea_orm::{ColumnTrait, Condition, DatabaseTransaction, EntityTrait, UpdateMany};
use uuid::Uuid;

use crate::database::Database;

use crate::error::Error;
use crate::job::JobContext;
use crate::time::Timestamp;

const JOB_RUNNER: &str = "job-";
/// Length of the name every try of one job starts with: the prefix and the id of the job.
const JOB_NAME: usize = JOB_RUNNER.len() + 36;

/// Who runs a move, a split or a merge for this try of job `job` (the holder of its lease): a new name at every call.
//
// Mỗi lần thử một tên: worker bị treo lúc job đã sang worker khác thì lần thử cũ không còn giữ lượt, dù cùng là một job.
pub(in crate::data::tenancy) fn job_runner(job: &JobContext) -> String {
    let own = Uuid::now_v7().simple().to_string();
    format!("{JOB_RUNNER}{}-{}", job.id, own.get(20..).unwrap_or_default())
}

/// The name the tries of a job share, when `runner` is one of them ([`job_runner`]).
fn job_name(runner: &str) -> Option<&str> {
    runner.get(..JOB_NAME).filter(|name| name.starts_with(JOB_RUNNER))
}

/// Runs `runner` may take at `at`: nobody holds them, or the holder is `runner` itself or an earlier try of the same job
/// (the queue started this try because that one is over). `holder`, `until`: the columns of the lease.
pub(in crate::data::tenancy) fn free_for<C: ColumnTrait>(
    runner: &str,
    at: Timestamp,
    holder: C,
    until: C,
) -> Condition {
    let free = Condition::any().add(until.is_null()).add(until.lt(at)).add(holder.eq(runner));
    match job_name(runner) {
        Some(job) => free.add(holder.starts_with(job)),
        None => free,
    }
}

/// Commits `transaction` only if this party still holds its run: `held` is the statement that extends its lease, which
/// must change one row; otherwise nothing is committed and the answer is `lost`. `at_control`: the transaction is on the
/// control database, where the run is (asked before it opened: SQLite has one write connection); the hold of the worker on
/// the job of `runner` is extended with the lease then.
//
// Hai database khác nhau: dòng của lượt bị khoá trong một transaction ở database điều khiển cho tới khi `transaction` đã
// commit, nên bên khác không nhận được lượt ở giữa lần hỏi và lần commit, dù bên này bị treo đúng lúc đó.
pub(in crate::data::tenancy) async fn commit_held<E: EntityTrait>(
    control: &Database,
    transaction: DatabaseTransaction,
    at_control: bool,
    runner: &str,
    held: UpdateMany<E>,
    lost: Error,
) -> Result<(), Error> {
    if at_control {
        if held.exec(&transaction).await?.rows_affected != 1 {
            return Err(lost);
        }
        // SQLite: vòng gia hạn của worker đang đợi chính transaction này. Gia hạn ở đây để không worker nào nhận job ngay
        // khi khoá ghi được nhả.
        if let Some(id) = job_name(runner).and_then(|name| name[JOB_RUNNER.len()..].parse().ok()) {
            crate::job::extend_claim(&transaction, id).await?;
        }
        return Ok(transaction.commit().await?);
    }
    let lease = control.begin_write().await?;
    if held.exec(&lease).await?.rows_affected != 1 {
        return Err(lost);
    }
    transaction.commit().await?;
    if let Err(error) = lease.commit().await {
        tracing::warn!(runner, error = %error, "lease of a tenant run not extended");
    }
    Ok(())
}

/// Runs `work`, calling `renew` every `every` until it finishes. The renewals are part of the same future: dropping it
/// (the job that runs the step ran out of time, the request was cut off) ends them too, so the lease of a run nobody
/// works on lapses by itself and another party can resume or stop the run. An error of `renew` (another party took the
/// run over) drops the work and is the outcome.
//
// Không `tokio::spawn`: task tách riêng sống tiếp khi future của bước bị drop và gia hạn mãi. Cũng không trả lease ngay
// lúc drop: transaction đang dở của bước có thể chưa rollback xong, bên khác phải chờ hết hạn lease.
pub(in crate::data::tenancy) async fn renewing<T, Renew, Renewed>(
    every: Duration,
    renew: Renew,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error>
where
    Renew: FnMut() -> Renewed,
    Renewed: Future<Output = Result<(), Error>>,
{
    tokio::select! {
        biased;
        outcome = work => outcome,
        lost = until_lost(every, renew) => Err(lost),
    }
}

/// Paces a check in a loop of short writes: due at the first one, then once every ten seconds, well inside a lease.
//
// Đồng hồ thật, không phải `Instant`: `Instant` không chạy lúc máy ngủ, mà lease vẫn hết hạn.
#[derive(Default)]
pub(in crate::data::tenancy) struct Paced(Option<Timestamp>);

impl Paced {
    pub(in crate::data::tenancy) fn due(&mut self) -> bool {
        let now = Timestamp::now();
        let recent = SignedDuration::ZERO..SignedDuration::from_secs(10);
        let due = self.0.is_none_or(|last| !recent.contains(&now.duration_since(last)));
        if due {
            self.0 = Some(now);
        }
        due
    }
}

async fn until_lost<Renewed: Future<Output = Result<(), Error>>>(
    every: Duration,
    mut renew: impl FnMut() -> Renewed,
) -> Error {
    loop {
        tokio::time::sleep(every).await;
        if let Err(lost) = renew().await {
            return lost;
        }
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
            std::future::ready(Ok(()))
        };
        let work = std::future::pending::<Result<(), Error>>();
        let held = renewing(Duration::from_millis(1), renew, work);
        // Đợi tới khi đã gia hạn vài lần rồi drop future đang chạy.
        tokio::select! {
            _ = held => {}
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
        let renew = || std::future::ready(Ok(()));
        let done = renewing(Duration::from_secs(60), renew, async { Ok(7) }).await;
        assert_eq!(done.unwrap(), 7);
    }

    // Lần gia hạn thấy bên khác đã nhận lượt: việc dừng ngay ở đó, không chạy tới lần ghi kế tiếp.
    #[tokio::test]
    async fn the_work_stops_once_the_run_is_lost() {
        let lost = || std::future::ready(Err(Error::conflict("test.lost", "Lost.")));
        let work = std::future::pending::<Result<(), Error>>();
        let stopped = renewing(Duration::from_millis(1), lost, work).await;
        assert_eq!(stopped.unwrap_err().code(), "test.lost");
    }

    // Tên mỗi lần thử một khác, vừa cột `runner` (64 ký tự), và lần sau nhận ra lần trước của cùng job.
    #[test]
    fn every_try_of_a_job_has_its_own_name() {
        let job = Uuid::now_v7();
        let name = |own: &str| format!("{JOB_RUNNER}{job}-{own}");
        assert_eq!(job_name(&name("0123456789ab")), Some(format!("{JOB_RUNNER}{job}").as_str()));
        assert!(name("0123456789ab").len() <= 64);
        assert_eq!(job_name("cancel-01a2bb95-b003-7454-9282-731af5b4a15d"), None);
        assert_eq!(job_name("cli"), None);
    }
}
