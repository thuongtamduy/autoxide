//! [`TestClock`]: the clock of one test, moved by hand.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::time::Clock;

/// The clock of one test ([`TestDatabase::clock`](crate::TestDatabase::clock),
/// [`TestApp::clock`](crate::TestApp::clock)). Everything the test runs inside [`TestDatabase::run`](
/// crate::TestDatabase::run) reads its time from it through `Timestamp::now`: services called directly, requests
/// to a [`TestApp`](crate::TestApp) (handlers and the HTTP layer), jobs (`TestApp::run_jobs` runs a job once its
/// `run_at` has passed by this clock), and the work the kernel spawns on their behalf. Other tests running in the
/// same process keep their own clock.
///
/// It follows the system clock until moved: [`set`](Self::set) stops it at an instant, [`advance`](Self::advance)
/// moves it. A test of a time rule (an expiry, a schedule, a grace period) sets a fixed instant first, so it never
/// compares against the real time:
///
/// ```no_run
/// # async fn example(test: &autoxide_testkit::TestDatabase) {
/// use autoxide_kernel::time::{Duration, Timestamp};
///
/// let start = Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap();
/// test.clock().set(start);
/// // … schedule something for 08:10 …
/// test.clock().advance(Duration::from_mins(10));
/// assert_eq!(Timestamp::now(), start + Duration::from_mins(10));
/// # }
/// ```
///
/// Not covered: tasks the test spawns itself (`tokio::spawn`; run their body inside [`run`](Self::run)), the time the
/// database reads itself in SQL, and the instant inside UUIDv7 IDs (a rule that reads the time from an ID still sees
/// the real time).
#[derive(Clone, Debug, Default)]
pub struct TestClock(Clock);

impl TestClock {
    /// This clock's time (what `Timestamp::now` answers inside the test).
    pub fn now(&self) -> Timestamp {
        self.0.now()
    }

    /// Stops the clock at `at`: it stays there until moved again.
    pub fn set(&self, at: Timestamp) {
        self.0.set(at);
    }

    /// Moves the clock by `by` (back with a negative duration).
    pub fn advance(&self, by: Duration) {
        self.0.advance(by);
    }

    /// Runs `work` reading this clock, for a task the test spawns itself:
    /// `let clock = test.clock().clone(); tokio::spawn(async move { clock.run(work).await })`.
    pub async fn run<F: std::future::Future>(&self, work: F) -> F::Output {
        self.0.run(work).await
    }
}
