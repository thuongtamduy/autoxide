// Placement hỏng (database không mở được, sai URL, mất mạng, thiếu bảng) không được làm worker và bộ phát event
// ngừng việc của mọi khách. Placement có database riêng mà lỗi thì bị bỏ qua tới hết thời gian chờ (5 giây, gấp đôi
// mỗi lần lỗi liền nhau, tối đa 5 phút), rồi thử lại; log một dòng mỗi lần thử hỏng, không mỗi giây. Lỗi của database
// điều khiển (placement `main`, hay placement không có URL riêng nên dùng chung database đó) vẫn trả lên như cũ.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::{DatabaseRegistry, lock};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{MAIN_PLACEMENT, PlacementId, TenancyMode};

/// The wait after the first failure; doubles with each failure in a row.
const FIRST_WAIT: Duration = Duration::from_secs(5);
/// The longest wait before a failing placement is tried again.
const MAX_WAIT: Duration = Duration::from_secs(300);

/// A database the worker and the event dispatcher work on: placement, name, connection.
pub(crate) type WorkPlacement = (PlacementId, String, Database);

/// Placements whose own database failed, and when each is tried again.
#[derive(Default)]
pub(super) struct Outages(Mutex<HashMap<PlacementId, Outage>>);

struct Outage {
    /// Failures in a row.
    failures: u32,
    retry_at: Instant,
}

impl Outages {
    /// The placement failed recently and is still waiting before the next try.
    fn waiting(&self, id: PlacementId) -> bool {
        lock(&self.0).get(&id).is_some_and(|outage| outage.retry_at > Instant::now())
    }

    fn failed(&self, id: PlacementId, name: &str, error: &Error) {
        let failures = {
            let mut outages = lock(&self.0);
            let outage =
                outages.entry(id).or_insert(Outage { failures: 0, retry_at: Instant::now() });
            outage.failures = outage.failures.saturating_add(1);
            outage.retry_at = Instant::now() + wait(outage.failures);
            outage.failures
        };
        metrics::counter!("kernel_placement_failures_total").increment(1);
        tracing::warn!(
            placement = %name,
            placement_id = %id,
            failures,
            retry_in_seconds = wait(failures).as_secs(),
            error = %error,
            "placement database failed; its jobs and events are skipped until the next try"
        );
    }

    fn recovered(&self, id: PlacementId, name: &str) {
        // Đường nóng: khoá ngắn, chỉ ghi log khi placement vừa hết hỏng.
        if lock(&self.0).remove(&id).is_some() {
            tracing::info!(placement = %name, placement_id = %id, "placement database works again");
        }
    }
}

/// [`FIRST_WAIT`] doubled per failure in a row, at most [`MAX_WAIT`].
fn wait(failures: u32) -> Duration {
    let doubled = FIRST_WAIT.saturating_mul(1u32 << Ord::min(failures.saturating_sub(1), 16));
    Ord::min(doubled, MAX_WAIT)
}

impl DatabaseRegistry {
    /// Like [`databases`](Self::databases), for the worker and the event dispatcher: a placement whose own
    /// database cannot be opened is left out of this round (logged), and so is one that failed recently, until
    /// its wait ends. Errors of the control database are returned.
    pub(crate) async fn work_databases(&self) -> Result<Vec<WorkPlacement>, Error> {
        let mut all = Vec::new();
        if self.0.config.worker_placements.includes("main") {
            all.push((MAIN_PLACEMENT, "main".to_owned(), self.0.control.clone()));
        }
        if self.0.mode == TenancyMode::Single {
            return Ok(all);
        }
        // Như `databases`: placement chưa đủ migration đợi `migrate up --all`.
        let select = Query::select()
            .columns(["id", "name", "url_sealed", "read_url_sealed"].map(Alias::new))
            .from(Alias::new("kernel_placements"))
            .and_where(Expr::col(Alias::new("id")).ne(MAIN_PLACEMENT.as_uuid()))
            .and_where(Expr::col(Alias::new("schema_state")).eq("ready"))
            .order_by(Alias::new("name"), sea_orm::sea_query::Order::Asc)
            .to_owned();
        for row in self.0.control.read().query_all(&select).await? {
            let name: String = row.try_get("", "name")?;
            if !self.0.config.worker_placements.includes(&name) {
                continue;
            }
            let id = PlacementId::from_uuid(row.try_get::<Uuid>("", "id")?);
            if self.0.outages.waiting(id) {
                continue;
            }
            let url: Option<String> = row.try_get("", "url_sealed")?;
            let read_url: Option<String> = row.try_get("", "read_url_sealed")?;
            match self.open_placement(id, url, read_url).await {
                Ok(database) => all.push((id, name, database)),
                Err(error) => self.0.outages.failed(id, &name, &error),
            }
        }
        Ok(all)
    }

    /// Runs `work` on `placement` unless it failed recently (`None`, `work` does not run). When it fails on the
    /// placement's own database the error is logged, the placement waits before the next try, and the result is
    /// `None`: other placements go on. An error on the control database is returned.
    pub(crate) async fn isolate<T>(
        &self,
        (id, name, database): &WorkPlacement,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<Option<T>, Error> {
        // `Future` lười: chưa `await` thì `work` chưa chạy gì, nên bỏ qua ở đây là không đụng database.
        let own = database.instance() != self.0.control.instance();
        if own && self.0.outages.waiting(*id) {
            return Ok(None);
        }
        match work.await {
            Ok(value) => {
                if own {
                    self.0.outages.recovered(*id, name);
                }
                Ok(Some(value))
            }
            Err(error) if own => {
                self.0.outages.failed(*id, name, &error);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thoi_gian_cho_gap_doi_toi_tran() {
        assert_eq!(wait(1), Duration::from_secs(5));
        assert_eq!(wait(2), Duration::from_secs(10));
        assert_eq!(wait(4), Duration::from_secs(40));
        assert_eq!(wait(7), MAX_WAIT);
        assert_eq!(wait(u32::MAX), MAX_WAIT);
    }

    #[test]
    fn hong_roi_cho_lanh_thi_xoa() {
        let outages = Outages::default();
        let id = PlacementId::from_uuid(Uuid::now_v7());
        assert!(!outages.waiting(id));
        outages.failed(id, "p1", &Error::internal("down"));
        assert!(outages.waiting(id));
        outages.recovered(id, "p1");
        assert!(!outages.waiting(id));
    }
}
