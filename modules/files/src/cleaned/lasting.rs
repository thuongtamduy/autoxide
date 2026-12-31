//! Việc dài mà mọi request hỏi tới dùng chung một lần làm, và không mất khi request bị cắt.
//!
//! Future của Rust bị bỏ là dừng ngay tại chỗ: hạn của request (30 giây) cắt một lần đọc ảnh lớn thì lần gọi sau phải đọc lại
//! từ đầu, và lại bị cắt. Nên việc chạy ở một task riêng (`tokio::spawn`, không chết theo request); request bỏ đi thì task ở
//! lại làm nốt nếu còn chỗ ([`Leftover`]), lần gọi sau chờ tiếp chính task đó hay nhận kết quả đã xong. Hết chỗ thì task dừng
//! cùng request: số việc không ai chờ luôn có trần, và không ai phải xếp hàng sau chúng.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Số việc được làm nốt sau khi request bỏ đi: của cả tiến trình, và của các file cùng một chủ — một người tải lên nhiều ảnh
/// nặng không chiếm hết phần của người khác.
const LEFT_MAX: usize = 6;
const LEFT_EACH: usize = 2;

/// Chủ của file mà việc đang đọc.
pub(crate) type Owner = (TenantId, Uuid);

/// Các việc đang được làm nốt mà không request nào chờ.
#[derive(Debug, Default, Clone)]
pub(crate) struct Leftover(Arc<Mutex<HashMap<Owner, usize>>>);

impl Leftover {
    fn held(&self) -> std::sync::MutexGuard<'_, HashMap<Owner, usize>> {
        // Bộ đếm luôn đúng dù một thread panic khi giữ khoá.
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Một chỗ cho việc của `owner`; `None`: hết chỗ.
    fn take(&self, owner: Owner) -> Option<Left> {
        let mut held = self.held();
        let own = held.get(&owner).copied().unwrap_or_default();
        if own >= LEFT_EACH || held.values().sum::<usize>() >= LEFT_MAX {
            return None;
        }
        held.insert(owner, own + 1);
        Some(Left { all: self.clone(), owner })
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.held().values().sum()
    }
}

/// Một chỗ đang dùng, trả lại khi bị bỏ.
#[derive(Debug)]
struct Left {
    all: Leftover,
    owner: Owner,
}

impl Drop for Left {
    fn drop(&mut self) {
        let mut held = self.all.held();
        match held.get_mut(&self.owner) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                held.remove(&self.owner);
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Lasting<T> {
    value: OnceLock<T>,
    /// Task đang làm giữ lượt; người khác chờ lượt trong chính request của mình nên không để lại gì khi bỏ đi.
    turn: Arc<tokio::sync::Mutex<()>>,
}

// Viết tay: `derive` đòi `T: Default`, mà chỗ này lúc đầu trống.
impl<T> Default for Lasting<T> {
    fn default() -> Self {
        Lasting { value: OnceLock::new(), turn: Arc::default() }
    }
}

impl<T: Clone + Send + Sync + 'static> Lasting<T> {
    /// Kết quả đã có, hay làm `work` trên file của `owner`. Lỗi không được nhớ: người chờ kế tiếp làm lại.
    pub(crate) async fn get<W>(
        self: &Arc<Self>,
        leftover: &Leftover,
        owner: Owner,
        work: impl FnOnce() -> W,
    ) -> Result<T, Error>
    where
        W: Future<Output = Result<T, Error>> + Send + 'static,
    {
        if let Some(value) = self.value.get() {
            return Ok(value.clone());
        }
        let turn = self.turn.clone().lock_owned().await;
        if let Some(value) = self.value.get() {
            return Ok(value.clone());
        }
        let place = Arc::new(OnceLock::new());
        let (own, work, left) = (self.clone(), work(), place.clone());
        let task = tokio::spawn(async move {
            // Trả chỗ rồi nhả lượt khi task kết thúc, kể cả khi `work` panic hay bị dừng.
            let _held = (left, turn);
            let value = work.await?;
            Ok(own.value.get_or_init(|| value).clone())
        });
        let mut waiting = Waiting { task, leftover, owner, place };
        (&mut waiting.task).await.map_err(Error::internal)?
    }
}

/// Request đang chờ một task. Bị bỏ khi task chưa xong thì quyết định task ở lại hay dừng.
struct Waiting<'a, T> {
    task: JoinHandle<Result<T, Error>>,
    leftover: &'a Leftover,
    owner: Owner,
    /// Chỗ của task khi nó ở lại; task cùng giữ nên chỗ được trả khi cả hai xong.
    place: Arc<OnceLock<Left>>,
}

impl<T> Drop for Waiting<'_, T> {
    fn drop(&mut self) {
        if self.task.is_finished() {
            return;
        }
        match self.leftover.take(self.owner) {
            // Mới đặt lần đầu nên luôn vào được.
            Some(left) => drop(self.place.set(left)),
            None => self.task.abort(),
        }
    }
}
