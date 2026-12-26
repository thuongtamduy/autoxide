//! Running a test at the instants where rules about time break: another day of the week, around midnight in UTC and in
//! Vietnam, the end of a month or a year, a leap day.
//!
//! Two ways, for two questions. [`TestDatabase::run_at`] is for a test of a rule about time: it always checks every
//! instant that matters. The environment variable [`TEST_CLOCK_START`] is for finding tests that depend on the moment
//! they run at without meaning to: run a whole suite with it, once per instant.

use autoxide_kernel::time::{Duration, Timestamp};

use crate::{TEST_DATABASE_URL, TestClock, TestDatabase, TestDatabaseError};

/// Name of the environment variable that starts the clock of every test at an instant (RFC 3339, e.g.
/// `2031-12-31T23:59:30Z`) instead of the machine's time; it runs on from there. Use a later instant than now: ids are
/// UUIDv7 and keep the machine's time.
pub const TEST_CLOCK_START: &str = "TEST_CLOCK_START";

/// The instants (all in the future, UTC) a rule about time is most likely to get wrong, for
/// [`TestDatabase::run_at`]: a morning of each day of the week, half a minute before midnight and one after it, in
/// Vietnam (UTC+7) and in UTC, on an ordinary day, at the end of a month and of a year, and around a leap day.
pub fn edge_instants() -> Vec<Timestamp> {
    // 02/06/2031 là thứ Hai; 03:00 UTC là 10 giờ sáng ở Việt Nam.
    let mornings = (2..=8).map(|day| (2031, 6, day, 3, 0, 0));
    let midnights = [
        (2031, 6, 18, 16, 59, 30),
        (2031, 6, 18, 17, 0, 30),
        (2031, 6, 18, 23, 59, 30),
        (2031, 6, 19, 0, 0, 30),
        (2031, 8, 31, 16, 59, 30),
        (2031, 8, 31, 23, 59, 30),
        (2031, 12, 31, 16, 59, 30),
        (2031, 12, 31, 23, 59, 30),
        (2032, 2, 28, 23, 59, 30),
        (2032, 2, 29, 3, 0, 0),
        (2032, 2, 29, 23, 59, 30),
    ];
    mornings
        .chain(midnights)
        .filter_map(|(year, month, day, hour, minute, second)| {
            Timestamp::from_utc(year, month, day, hour, minute, second)
        })
        .collect()
}

impl TestClock {
    /// The clock a test starts with: the machine's time, or [`TEST_CLOCK_START`].
    pub(crate) fn at_start() -> Result<Self, TestDatabaseError> {
        let clock = TestClock::default();
        if let Ok(text) = std::env::var(TEST_CLOCK_START)
            && !text.trim().is_empty()
        {
            let start = Timestamp::parse_rfc3339(text.trim()).map_err(|error| {
                TestDatabaseError(format!(
                    "{TEST_CLOCK_START} `{text}` is not an RFC 3339 instant: {error}"
                ))
            })?;
            clock.start_from(start);
        }
        Ok(clock)
    }

    /// Moves the clock to `start`, from where it runs on.
    fn start_from(&self, start: Timestamp) {
        let seconds = start.as_unix_seconds() - self.now().as_unix_seconds();
        self.advance(Duration::from_secs(seconds));
    }
}

impl TestDatabase {
    /// Runs `test` once per instant of `starts`, one after the other, each time on a new empty database (chosen like
    /// [`run`](Self::run)) with the clock started at that instant. A failure prints the instant.
    ///
    /// ```no_run
    /// # async fn example() {
    /// use autoxide_testkit::{TestDatabase, edge_instants};
    ///
    /// TestDatabase::run_at(edge_instants(), async |test| {
    ///     // … what must hold whenever it runs …
    /// })
    /// .await
    /// .unwrap();
    /// # }
    /// ```
    pub async fn run_at(
        starts: impl IntoIterator<Item = Timestamp>,
        test: impl AsyncFn(&TestDatabase),
    ) -> Result<(), TestDatabaseError> {
        let configured = std::env::var(TEST_DATABASE_URL).ok();
        for start in starts {
            Self::run_for(configured.as_deref(), async |database| {
                database.clock().start_from(start);
                // In khi bài test đỏ (panic đi qua đây): không có dòng này thì không biết mốc nào làm nó đỏ.
                let failing = Failing(start);
                test(database).await;
                std::mem::forget(failing);
            })
            .await?;
        }
        Ok(())
    }
}

/// Prints the instant when dropped, which only a failing test does.
struct Failing(Timestamp);

impl Drop for Failing {
    #[allow(clippy::print_stderr)]
    fn drop(&mut self) {
        eprintln!("the test failed with its clock started at {}", self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    // Mỗi mốc một database trống, đồng hồ chạy tiếp từ mốc đó.
    #[tokio::test]
    async fn chay_mot_test_o_nhieu_moc() {
        let seen = Mutex::new(Vec::new());
        let starts = edge_instants();
        assert_eq!(starts.len(), 18);
        TestDatabase::run_at(starts.iter().copied().take(3), async |test| {
            let now = Timestamp::now();
            assert_eq!(now.as_unix_seconds(), test.clock().now().as_unix_seconds());
            seen.lock().unwrap().push((now.as_unix_seconds(), test.url().to_owned()));
        })
        .await
        .unwrap();
        let mut seen = seen.into_inner().unwrap();
        for ((now, _), start) in seen.iter().zip(&starts) {
            assert!((0..60).contains(&(now - start.as_unix_seconds())), "{now} {start}");
        }
        seen.dedup_by(|one, other| one.1 == other.1);
        assert_eq!(seen.len(), 3, "mỗi mốc một database");
    }
}
