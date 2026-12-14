// Nhịp chép: chép một lúc rồi nghỉ, để một lần chép dài (backup theo lịch) không chiếm liền CPU của tiến trình và
// kết nối database trong lúc máy chủ đang phục vụ request. Nghỉ GIỮA các lô trong cùng snapshot đọc: dữ liệu đọc ra
// vẫn là của đúng một thời điểm, chỉ chậm hơn.

use std::time::{Duration, Instant};

/// How fast a copy runs: the share of its time spent copying (1 to 100 percent); it rests the rest between batches
/// of rows. [`Pace::FULL`] (the default) never rests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    percent: u8,
}

impl Pace {
    /// Copy without resting.
    pub const FULL: Pace = Pace { percent: 100 };

    /// Copy `percent` of the time (clamped to 1..=100).
    pub fn percent(percent: u8) -> Self {
        Pace { percent: percent.clamp(1, 100) }
    }

    /// The share of the time spent copying, in percent.
    pub fn as_percent(self) -> u8 {
        self.percent
    }

    /// The rest due after `worked` of copying.
    fn rest_after(self, worked: Duration) -> Duration {
        let percent = u32::from(self.percent);
        worked * (100 - percent) / percent
    }
}

impl Default for Pace {
    fn default() -> Self {
        Pace::FULL
    }
}

/// Work done before the copy considers resting: rests are long enough to matter to the scheduler and few enough
/// not to cost much in timer wake-ups.
const SLICE: Duration = Duration::from_millis(50);

/// Keeps a copy at its [`Pace`]: call [`after_batch`](Pacer::after_batch) after each batch of rows.
#[derive(Debug)]
pub(crate) struct Pacer {
    pace: Pace,
    since: Instant,
}

impl Pacer {
    pub(crate) fn new(pace: Pace) -> Self {
        Pacer { pace, since: Instant::now() }
    }

    /// Rests when the work since the last rest is at least [`SLICE`], for as long as the pace asks.
    pub(crate) async fn after_batch(&mut self) {
        if self.pace == Pace::FULL {
            return;
        }
        let worked = self.since.elapsed();
        if worked < SLICE {
            return;
        }
        tokio::time::sleep(self.pace.rest_after(worked)).await;
        self.since = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Nghỉ đúng tỉ lệ: 50% thì nghỉ bằng thời gian làm, 25% thì gấp ba, 100% thì không nghỉ.
    #[test]
    fn nghi_dung_ti_le_cua_nhip() {
        let worked = Duration::from_millis(80);
        assert_eq!(Pace::percent(50).rest_after(worked), worked);
        assert_eq!(Pace::percent(25).rest_after(worked), worked * 3);
        assert_eq!(Pace::FULL.rest_after(worked), Duration::ZERO);
        assert_eq!(Pace::percent(0), Pace::percent(1));
        assert_eq!(Pace::percent(200), Pace::FULL);
        assert_eq!(Pace::default(), Pace::FULL);
    }
}
