//! A job that puts itself off: [`Deferred`] (experimental, `unstable::job`).

use std::time::Duration;

use crate::error::Error;

/// What a runner returns (`Err(Deferred::until(at).into())`) to put its job off until `at` without counting the run:
/// the job is not done and has not failed — something it needs is not available yet (a per-tenant sending limit, a
/// partner's quota). The worker puts the job back in the queue, due at `at`, with the same number of attempts left,
/// so a job put off many times never reaches the dead-letter queue for it. The runner must not have done the work
/// (or must tolerate doing it again): the job runs again from the start. A time in the past runs the job again as
/// soon as a worker is free; one further than [`MAX_DEFER`] ahead waits [`MAX_DEFER`].
///
/// Outside the worker (a runner called directly, in a test) it is an `internal_error` whose source is the
/// `Deferred`: [`Deferred::of`] finds it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deferred {
    until: crate::time::Timestamp,
}

/// The longest a [`Deferred`] job is put off at once.
pub const MAX_DEFER: Duration = Duration::from_secs(24 * 3600);

impl Deferred {
    /// Put the job off until `at`.
    pub const fn until(at: crate::time::Timestamp) -> Self {
        Deferred { until: at }
    }

    /// Put the job off for `wait` from now.
    pub fn by(wait: Duration) -> Self {
        let wait = jiff::SignedDuration::try_from(std::cmp::min(wait, MAX_DEFER))
            .unwrap_or(jiff::SignedDuration::ZERO);
        Deferred { until: crate::time::Timestamp::now() + wait }
    }

    /// When the job is due again.
    pub const fn at(&self) -> crate::time::Timestamp {
        self.until
    }

    /// The deferral `error` carries, if it is one: an error built from a [`Deferred`], or one whose chain of causes
    /// (`source()`) holds a `Deferred`.
    pub fn of(error: &Error) -> Option<Deferred> {
        // `source()` trả về nguyên nhân đã bọc trong `Error::internal`: `downcast_ref` (ép kiểu lúc chạy, như
        // `instanceof` của TypeScript) lấy lại `Deferred`. Đi hết chuỗi nguyên nhân: bên chạy bọc thêm một lớp vẫn hoãn.
        let mut cause = std::error::Error::source(error);
        while let Some(current) = cause {
            if let Some(deferred) = current.downcast_ref::<Deferred>() {
                return Some(*deferred);
            }
            cause = current.source();
        }
        None
    }
}

impl std::fmt::Display for Deferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the job is put off until {}", self.until)
    }
}

impl std::error::Error for Deferred {}

impl From<Deferred> for Error {
    fn from(deferred: Deferred) -> Self {
        Error::internal(deferred)
    }
}
