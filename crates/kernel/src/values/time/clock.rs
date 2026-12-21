//! Where [`Timestamp::now`] reads the time: the system clock, unless the current task runs under a [`Clock`] set by
//! hand (tests: a rule that depends on time — an expiry, a schedule, a grace period — is tested by moving the clock,
//! not by waiting).

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use super::{Duration, Timestamp};

tokio::task_local! {
    // Đồng hồ của task hiện tại. `task_local` gắn vào TASK (không phải thread, không phải biến toàn cục): test chạy song
    // song trong cùng tiến trình, mỗi test một task, nên đồng hồ giả của test này không rò sang test khác. Task khác
    // (việc nền) không thấy nó — trừ task kernel tách ra thay cho chính việc đó (`carry`).
    static CLOCK: Clock;
}

/// A clock moved by hand, for tests. Work run under it ([`run`](Self::run)) reads its time from
/// [`Timestamp::now`]: services, the HTTP layer, jobs (a job is due when its `run_at` has passed by this clock), and
/// the tasks the kernel spawns on behalf of that work. Other tasks — other tests in the same process included — keep
/// the system clock.
///
/// A new clock follows the system clock. [`set`](Self::set) stops it at an instant; [`advance`](Self::advance)
/// moves it forward (or back, with a negative duration) whether it is stopped or following the system clock.
/// Cloning shares the same clock.
//
// `Arc<Mutex<…>>`: bản sao (của testkit, của task con) cùng trỏ một trạng thái; `Mutex` thư viện chuẩn vì chỉ giữ
// trong lúc đọc / ghi một giá trị, không qua `await`.
#[derive(Clone, Debug, Default)]
pub struct Clock(Arc<Mutex<Reading>>);

#[derive(Clone, Copy, Debug)]
enum Reading {
    /// The system clock shifted by `offset`.
    System { offset: Duration },
    /// Stopped at an instant.
    Fixed(Timestamp),
}

impl Default for Reading {
    fn default() -> Self {
        Reading::System { offset: Duration::ZERO }
    }
}

impl Clock {
    /// A clock that follows the system clock until [`set`](Self::set) or [`advance`](Self::advance).
    pub fn new() -> Self {
        Self::default()
    }

    /// This clock's time, truncated to microseconds like [`Timestamp::now`].
    pub fn now(&self) -> Timestamp {
        match *self.reading() {
            Reading::System { offset } => system_now() + offset,
            Reading::Fixed(at) => at,
        }
    }

    /// Stops the clock at `at` (truncated to microseconds): it stays there until moved again.
    pub fn set(&self, at: Timestamp) {
        *self.reading() = Reading::Fixed(Timestamp::from(jiff::Timestamp::from(at)));
    }

    /// Moves the clock by `by`.
    pub fn advance(&self, by: Duration) {
        let mut reading = self.reading();
        *reading = match *reading {
            Reading::System { offset } => Reading::System { offset: offset + by },
            Reading::Fixed(at) => Reading::Fixed(at + by),
        };
    }

    /// Runs `work` with [`Timestamp::now`] reading this clock.
    pub async fn run<F: Future>(&self, work: F) -> F::Output {
        CLOCK.scope(self.clone(), work).await
    }

    fn reading(&self) -> std::sync::MutexGuard<'_, Reading> {
        // Mutex "bị đầu độc" (một thread panic khi đang giữ) vẫn giữ giá trị hợp lệ: chỉ là một bản ghi `Copy`.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The system clock, truncated to microseconds.
fn system_now() -> Timestamp {
    Timestamp::from(jiff::Timestamp::now())
}

/// Now: the clock of the current task ([`Clock::run`]) if any, the system clock otherwise. Behind [`Timestamp::now`].
// Chạy thật không có đồng hồ nào gắn vào task: `try_with` chỉ đọc một ô thread-local rồi trả lỗi — vài nano giây.
pub(super) fn now() -> Timestamp {
    CLOCK.try_with(Clock::now).unwrap_or_else(|_| system_now())
}

// `future` chạy với đồng hồ của task đang gọi, kể cả khi đem sang task khác (`tokio::spawn`): cho việc kernel tách ra
// thay cho request hay lượt chạy job (`http::DetachedTasks`, các job của `Worker`), để chúng thấy cùng giờ với việc
// sinh ra chúng.
pub(crate) fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let clock = CLOCK.try_with(Clock::clone).ok();
    async move {
        match clock {
            Some(clock) => CLOCK.scope(clock, future).await,
            None => future.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dong_ho_chi_ap_cho_task_cua_no() {
        let clock = Clock::new();
        let at = Timestamp::from_utc(2030, 1, 2, 3, 4, 5).unwrap();
        clock.set(at);
        let (inside, carried, plain) = clock
            .run(async {
                let carried = tokio::spawn(carry(async { Timestamp::now() }));
                let plain = tokio::spawn(async { Timestamp::now() });
                (Timestamp::now(), carried.await.unwrap(), plain.await.unwrap())
            })
            .await;
        assert_eq!(inside, at);
        assert_eq!(carried, at);
        assert_ne!(plain, at, "task không mang đồng hồ dùng giờ hệ thống");
        assert_ne!(Timestamp::now(), at, "ngoài `run` dùng giờ hệ thống");
    }

    #[tokio::test]
    async fn set_va_advance() {
        let clock = Clock::new();
        let at = Timestamp::from_utc(2030, 1, 2, 3, 4, 5).unwrap();
        clock.set(at);
        clock.advance(Duration::from_mins(10));
        assert_eq!(clock.now(), at + Duration::from_mins(10));
        clock.advance(Duration::from_mins(-30));
        assert_eq!(clock.now(), at - Duration::from_mins(20));

        // Đồng hồ theo giờ hệ thống: `advance` dời cả đồng hồ, không dừng nó — giờ đọc được không lùi dưới
        // mốc trước khi dời + khoảng dời (so tương đối, không so với giờ thật).
        let following = Clock::new();
        let before = following.now();
        following.advance(Duration::from_days(1));
        assert!(following.now() >= before + Duration::from_days(1));
        // Bản sao dùng chung trạng thái.
        let copy = following.clone();
        copy.set(at);
        assert_eq!(following.now(), at);
    }
}
