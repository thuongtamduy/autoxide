//! Keeping the lease of a run (a move, a split / merge) while a step works.

use std::time::Duration;

use jiff::SignedDuration;
use sea_orm::{ColumnTrait, Condition, DatabaseTransaction, EntityTrait, UpdateMany};

use super::fence::Fence;
use crate::database::Database;
use crate::error::Error;
use crate::job::JobContext;
use crate::time::Timestamp;

const JOB_RUNNER: &str = "job-";
/// Length of the name every try of one job starts with: the prefix and the id of the job.
const JOB_NAME: usize = JOB_RUNNER.len() + 36;

/// Who runs a move, a split or a merge for this try of job `job` (the holder of its lease): a new name at every call,
/// after the names of the earlier tries in text order.
//
// Mỗi lần thử một tên: worker bị treo lúc job đã sang worker khác thì lần thử cũ không còn giữ lượt, dù cùng là một job.
// Xếp theo số lần thử (database đếm lúc nhận job) rồi mới tới giờ: đồng hồ của hai máy có thể lệch.
pub(in crate::data::tenancy) fn job_runner(job: &JobContext) -> String {
    try_name(job.id, job.attempt, Timestamp::now())
}

fn try_name(job: uuid::Uuid, attempt: i32, began: Timestamp) -> String {
    format!("{JOB_RUNNER}{job}-{attempt:08x}{:012x}", began.as_unix_millis())
}

/// The name the tries of a job share, when `runner` is one of them ([`job_runner`]).
fn job_name(runner: &str) -> Option<&str> {
    runner.get(..JOB_NAME).filter(|name| name.starts_with(JOB_RUNNER))
}

/// Whether `runner` is a job, which the queue tries again by itself, not a command.
pub(in crate::data::tenancy) fn is_job(runner: &str) -> bool {
    job_name(runner).is_some()
}

/// Whether another party than the job of `runner` took the run last and let it go in order (`holder`, `until`: the columns
/// of the lease): it goes on with the run between two steps, or leaves it to its operator.
pub(in crate::data::tenancy) fn left_to_another(
    holder: Option<&str>,
    until: Option<Timestamp>,
    runner: &str,
) -> bool {
    until.is_none()
        && holder.is_some_and(|holder| job_name(holder).is_none_or(|job| !runner.starts_with(job)))
}

/// Runs `runner` may take at `at`: nobody holds them, or the holder is `runner` itself or an earlier try of the same job
/// (the queue started this try because that one is over; never the reverse). `holder`, `until`: the columns of the lease.
pub(in crate::data::tenancy) fn free_for<C: ColumnTrait>(
    runner: &str,
    at: Timestamp,
    holder: C,
    until: C,
) -> Condition {
    let free = Condition::any().add(until.is_null()).add(until.lt(at)).add(holder.eq(runner));
    match job_name(runner) {
        // Tên các lần thử của một job cùng độ dài, chỉ khác phần số hệ 16: collation nào của database cũng xếp như nhau.
        Some(job) => free.add(Condition::all().add(holder.starts_with(job)).add(holder.lt(runner))),
        None => free,
    }
}

/// Commits `transaction` only if this party still holds its run: `held` is the statement that extends its lease, which
/// must change one row; otherwise nothing is committed and the answer is `lost`. `at_control`: the transaction is on the
/// control database, where the run is (asked before it opened: SQLite has one write connection); the hold of the worker on
/// the job of `runner` is extended with the lease then.
//
// Hai database khác nhau: dòng của lượt bị khoá ở database điều khiển cho tới khi `transaction` đã commit hay đã chết
// (`Fence`), nên bên khác không nhận được lượt ở giữa lần hỏi và lần commit, dù bên này bị treo đúng lúc đó.
pub(in crate::data::tenancy) async fn commit_held<E: EntityTrait>(
    control: &Database,
    transaction: DatabaseTransaction,
    at_control: bool,
    runner: &str,
    held: UpdateMany<E>,
    lost: Error,
) -> Result<(), Error> {
    let fence = Fence::open(control, transaction, at_control).await?;
    if held.exec(fence.at_control()).await?.rows_affected != 1 {
        return Err(lost);
    }
    // SQLite: vòng gia hạn của worker đang đợi chính transaction này. Gia hạn ở đây để không worker nào nhận job ngay
    // khi khoá ghi được nhả.
    if at_control
        && let Some(id) = job_name(runner).and_then(|name| name[JOB_RUNNER.len()..].parse().ok())
    {
        crate::job::extend_claim(fence.at_control(), id).await?;
    }
    fence.commit().await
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

/// What a loop of writes outside any transaction (stored files) works for.
#[async_trait::async_trait]
pub(in crate::data::tenancy) trait Holder: Send + Sync {
    /// An error once the loop must stop: another party took the run, the files became those of a serving tenant.
    async fn still_held(&self) -> Result<(), Error>;

    /// How long an answer stands. Default: well inside a lease.
    fn stands(&self) -> SignedDuration {
        SignedDuration::from_secs(10)
    }
}

/// Asks a [`Holder`] in a loop of short writes: before the first one, then whenever its last answer is too old.
//
// Đồng hồ thật, không phải `Instant`: `Instant` không chạy lúc máy ngủ, mà lease vẫn hết hạn.
#[derive(Default)]
pub(in crate::data::tenancy) struct Paced(Option<Timestamp>);

impl Paced {
    pub(in crate::data::tenancy) async fn ask(&mut self, holder: &dyn Holder) -> Result<(), Error> {
        let now = Timestamp::now();
        let recent = SignedDuration::ZERO..holder.stands();
        if self.0.is_none_or(|last| !recent.contains(&now.duration_since(last))) {
            holder.still_held().await?;
            self.0 = Some(now);
        }
        Ok(())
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
        let job = uuid::Uuid::now_v7();
        let at = Timestamp::now();
        let name = |attempt: i32| try_name(job, attempt, at);
        // Đồng hồ của máy chạy lần sau có thể chậm hơn.
        let (first, second) = (name(1), try_name(job, 2, at - SignedDuration::from_hours(1)));
        assert_eq!(job_name(&first), Some(format!("{JOB_RUNNER}{job}").as_str()));
        assert!(first.len() <= 64 && first.len() == second.len(), "{first} {second}");
        assert!(first < second && second < name(10) && name(255) < name(256));
        assert!(name(1) < try_name(job, 1, at + SignedDuration::from_secs(1)));
        assert_eq!(job_name("cancel-01a2bb95-b003-7454-9282-731af5b4a15d"), None);
        assert_eq!(job_name("cli"), None);
    }
}
