//! Work a request leaves running after it returns (see [`DetachedTasks`]).

use std::future::Future;
use std::sync::Arc;

use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The tasks requests leave running on their own: the idempotency layer runs a write command and saves its result in
/// a task of its own, so a client that disconnects (or an outer timeout) does not cut the command or its saved
/// result midway. On shutdown the server waits for them ([`wait`](Self::wait)) before closing the database:
/// otherwise the result of a finished command is lost and its key stays locked until the lock expires.
#[derive(Clone, Debug)]
pub struct DetachedTasks(Arc<watch::Sender<()>>);

impl Default for DetachedTasks {
    fn default() -> Self {
        DetachedTasks(Arc::new(watch::channel(()).0))
    }
}

impl DetachedTasks {
    /// Spawns `future` as a tracked task.
    pub(crate) fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        // Cách đếm task còn chạy giống `server.rs` (đếm kết nối): mỗi task giữ một bên nhận của kênh `watch`, bỏ khi
        // task xong — kể cả khi nó panic hay bị huỷ (Rust vẫn chạy `drop` cho biến cục bộ). Bên gửi thấy `closed()`
        // khi không còn bên nhận nào, tức mọi task đã xong. Không cần thêm thư viện (`TaskTracker` của tokio-util).
        let alive = self.0.subscribe();
        tokio::spawn(async move {
            let output = future.await;
            drop(alive);
            output
        })
    }

    /// The number of tasks still running.
    pub fn running(&self) -> usize {
        self.0.receiver_count()
    }

    /// Completes once no task is running (at once when none is).
    pub async fn wait(&self) {
        self.0.closed().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn cho_moi_task_xong_ke_ca_task_panic() {
        let tasks = DetachedTasks::default();
        tokio::time::timeout(Duration::from_secs(1), tasks.wait()).await.unwrap();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        tasks.spawn(async move {
            let _ = released.await;
        });
        tasks.spawn(async { panic!("task chết") });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(tasks.running(), 1, "task panic không còn bị đếm");
        assert!(tokio::time::timeout(Duration::from_millis(100), tasks.wait()).await.is_err());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), tasks.wait()).await.unwrap();
        assert_eq!(tasks.running(), 0);
    }
}
