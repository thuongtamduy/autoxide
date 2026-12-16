//! Đọc số đo của stream event trong test để chờ theo điều kiện thay vì ngủ cố định.
//!
//! Dùng bộ thu CỤC BỘ của luồng test (`set_default_local_recorder`): mỗi test thấy số đo của riêng nó, không lẫn với
//! test chạy song song, và không đụng bộ thu của cả tiến trình. Chạy được vì `#[tokio::test]` dùng runtime một luồng:
//! task của kết nối stream chạy ngay trên luồng này, nên số đo nó ghi rơi vào bộ thu cục bộ.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use metrics::LocalRecorderGuard;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle, PrometheusRecorder};

/// Bộ thu cục bộ đang bật; thả `Probe` thì trả lại bộ thu cũ.
pub struct Probe<'a> {
    handle: PrometheusHandle,
    _guard: LocalRecorderGuard<'a>,
}

impl<'a> Probe<'a> {
    /// `recorder` phải sống lâu hơn `Probe` (guard mượn nó): tạo bằng [`recorder`] ngay trước đó.
    pub fn start(recorder: &'a PrometheusRecorder) -> Self {
        Self { handle: recorder.handle(), _guard: metrics::set_default_local_recorder(recorder) }
    }

    /// Giá trị hiện tại của bộ đếm không nhãn `name` (0 nếu chưa ai tăng).
    pub fn counter(&self, name: &str) -> u64 {
        let text = self.handle.render();
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(' ')?.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Chờ tới khi bộ đếm `name` đạt `at_least`; trần 30 giây chỉ để test không treo (không phải mốc cần đạt).
    pub async fn wait_counter(&self, name: &str, at_least: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while self.counter(name) < at_least {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the counter {name} never reached {at_least}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// Bộ thu mới để đưa cho [`Probe::start`].
pub fn recorder() -> PrometheusRecorder {
    PrometheusBuilder::new().build_recorder()
}
