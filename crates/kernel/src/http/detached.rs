//! Work a request leaves running after it returns (see [`DetachedTasks`]).

use std::future::Future;
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;

/// The tasks requests leave running on their own: the idempotency layer runs a write command and saves its result in
/// a task of its own, so a client that disconnects (or an outer timeout) does not cut the command or its saved
/// result midway. On shutdown the server waits for them ([`wait`](Self::wait)) before closing the database:
/// otherwise the result of a finished command is lost and its key stays locked until the lock expires.
///
/// At most `AUTOXIDE_HTTP_MAX_CONNECTIONS` of them run at once (a [`Slot`] each): a client that disconnects frees its
/// connection while its command keeps running, so the connection limit alone would not bound them.
#[derive(Clone, Debug)]
pub struct DetachedTasks {
    alive: Arc<watch::Sender<()>>,
    slots: Option<Arc<Semaphore>>,
}

/// The right to run one more detached task ([`DetachedTasks::slot`]); given back when the task ends.
#[derive(Debug, Default)]
pub(crate) struct Slot {
    // Giữ vé tới khi task xong (bỏ biến là trả vé); không đọc tới.
    _permit: Option<OwnedSemaphorePermit>,
}

/// Marker on a request whose command already holds a [`Slot`] (a command of a sync batch run inside a batch that
/// holds one): the commands inside wait for the outer one, so they take no slot of their own — taking one could wait
/// forever on slots the outer commands hold.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SlotHeld;

impl Default for DetachedTasks {
    fn default() -> Self {
        DetachedTasks::limited(0)
    }
}

impl DetachedTasks {
    /// At most `limit` tasks at once; `0`: no limit.
    pub(crate) fn limited(limit: usize) -> Self {
        DetachedTasks {
            alive: Arc::new(watch::channel(()).0),
            slots: (limit > 0).then(|| Arc::new(Semaphore::new(limit))),
        }
    }

    /// Waits for a free slot (at once without a limit).
    pub(crate) async fn slot(&self) -> Slot {
        // `acquire_owned` chỉ lỗi khi semaphore bị đóng — ở đây không bao giờ đóng; lỡ có thì chạy không giới hạn
        // thay vì từ chối lệnh (như giới hạn số kết nối ở `server.rs`).
        match &self.slots {
            Some(slots) => Slot { _permit: slots.clone().acquire_owned().await.ok() },
            None => Slot::default(),
        }
    }

    /// Spawns `future` as a tracked task; it keeps `slot` until it ends.
    pub(crate) fn spawn<F>(&self, slot: Slot, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        // Cách đếm task còn chạy giống `server.rs` (đếm kết nối): mỗi task giữ một bên nhận của kênh `watch`, bỏ khi
        // task xong — kể cả khi nó panic hay bị huỷ (Rust vẫn chạy `drop` cho biến cục bộ). Bên gửi thấy `closed()`
        // khi không còn bên nhận nào, tức mọi task đã xong. Không cần thêm thư viện (`TaskTracker` của tokio-util).
        let alive = self.alive.subscribe();
        // Task chạy thay cho request: câu SQL của nó thuộc lần đo của request (`TestApp::statements`).
        let future = crate::database::carry_statement_scope(future);
        tokio::spawn(async move {
            let output = future.await;
            drop(alive);
            drop(slot);
            output
        })
    }

    /// The number of tasks still running.
    pub fn running(&self) -> usize {
        self.alive.receiver_count()
    }

    /// Completes once no task is running (at once when none is).
    pub async fn wait(&self) {
        self.alive.closed().await;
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
        tasks.spawn(Slot::default(), async move {
            let _ = released.await;
        });
        tasks.spawn(Slot::default(), async { panic!("task chết") });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(tasks.running(), 1, "task panic không còn bị đếm");
        assert!(tokio::time::timeout(Duration::from_millis(100), tasks.wait()).await.is_err());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), tasks.wait()).await.unwrap();
        assert_eq!(tasks.running(), 0);
    }

    // Client ngắt kết nối thì vé kết nối được trả nhưng lệnh vẫn chạy: giới hạn chung chặn số task tách ra; task xong
    // (kể cả panic) thì trả chỗ.
    #[tokio::test]
    async fn gioi_han_so_task_chay_cung_luc() {
        let tasks = DetachedTasks::limited(1);
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let first = tasks.slot().await;
        tasks.spawn(first, async move {
            let _ = released.await;
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), tasks.slot()).await.is_err(),
            "hết chỗ thì chờ"
        );
        release.send(()).unwrap();
        let second = tokio::time::timeout(Duration::from_secs(1), tasks.slot()).await.unwrap();
        tasks.spawn(second, async { panic!("task chết") });
        tokio::time::timeout(Duration::from_secs(1), tasks.slot()).await.unwrap();
        // Không giới hạn: không bao giờ chờ.
        let free = DetachedTasks::default();
        let _held = free.slot().await;
        tokio::time::timeout(Duration::from_millis(100), free.slot()).await.unwrap();
    }
}
