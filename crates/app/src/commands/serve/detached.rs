//! Tắt máy chủ: chờ việc request để lại chạy tiếp.

// Chờ các task request để lại tới `deadline`; quá hạn thì ghi log số task bị bỏ dở. `true`: mọi task đã xong.
pub(super) async fn wait(
    detached: &autoxide_kernel::unstable::http::DetachedTasks,
    deadline: tokio::time::Instant,
) -> bool {
    if detached.running() == 0 {
        return true;
    }
    tracing::info!(tasks = detached.running(), "shutting down: waiting for detached request work");
    if tokio::time::timeout_at(deadline, detached.wait()).await.is_err() {
        tracing::warn!(
            tasks = detached.running(),
            "stopped before detached request work finished; idempotency keys of those commands stay locked \
             until their lock expires"
        );
        return false;
    }
    true
}
