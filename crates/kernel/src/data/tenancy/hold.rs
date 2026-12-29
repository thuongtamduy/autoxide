//! Keeping the lease of a tenant ([`lease`](super::lease)) while something works on it.

use std::time::Duration;

use jiff::SignedDuration;

use crate::error::Error;
use crate::time::Timestamp;

/// Runs `work`, calling `renew` every `every` until it finishes. The renewals are part of the same future: dropping it
/// (the request was cut off) ends them too, so the lease of work nobody does lapses by itself and another party can take
/// the tenant. An error of `renew` (another party took it) drops the work and is the outcome.
//
// Không `tokio::spawn`: task tách riêng sống tiếp khi future của việc bị drop và gia hạn mãi. Cũng không trả lease ngay
// lúc drop: transaction đang dở của việc có thể chưa rollback xong, bên khác phải chờ hết hạn lease.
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
    /// An error once the loop must stop: another party took the tenant, or it is served again.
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

    // Lần gia hạn thấy bên khác đã nhận khách: việc dừng ngay ở đó, không chạy tới lần ghi kế tiếp.
    #[tokio::test]
    async fn the_work_stops_once_the_tenant_is_lost() {
        let lost = || std::future::ready(Err(Error::conflict("test.lost", "Lost.")));
        let work = std::future::pending::<Result<(), Error>>();
        let stopped = renewing(Duration::from_millis(1), lost, work).await;
        assert_eq!(stopped.unwrap_err().code(), "test.lost");
    }
}
