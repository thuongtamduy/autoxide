//! Điểm dừng cho test (chỉ có trong bản test): giữ một lệnh ở đúng chỗ (sau khi chèn tin, sau khi lưu bản ghi về) để
//! test chạy việc khác chen vào đúng khoảng đó. Gắn theo task (`task_local!`), nên test khác chạy song song không bị
//! dừng; ngoài `PAUSE.scope(…)` thì không làm gì.

use std::sync::Arc;
use tokio::sync::Notify;

tokio::task_local! {
    /// (báo "đã tới điểm dừng", chờ "đi tiếp").
    pub(crate) static PAUSE: Arc<(Notify, Notify)>;
}

/// Dừng ở đây nếu test đang giữ điểm dừng của task này.
pub(crate) async fn point() {
    if let Ok(pause) = PAUSE.try_with(Arc::clone) {
        pause.0.notify_one();
        pause.1.notified().await;
    }
}
