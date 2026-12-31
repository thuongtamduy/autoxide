//! Việc dài mà mọi request hỏi tới dùng chung một lần làm, và không mất khi request bị cắt.
//!
//! Future của Rust bị bỏ là dừng ngay tại chỗ: hạn của request (30 giây) cắt một lần đọc ảnh lớn thì lần gọi sau phải đọc lại
//! từ đầu, và lại bị cắt. Nên việc chạy ở một task riêng (`tokio::spawn`, không chết theo request); lần gọi sau chờ tiếp chính
//! task đó hay nhận kết quả đã xong.

use std::sync::{Arc, OnceLock};

use autoxide_kernel::error::Error;
use tokio::sync::Mutex;

#[derive(Debug)]
pub(crate) struct Lasting<T> {
    value: OnceLock<T>,
    /// Task đang làm giữ lượt; người khác chờ lượt trong chính request của mình nên không để lại task nào khi bỏ đi.
    turn: Arc<Mutex<()>>,
}

// Viết tay: `derive` đòi `T: Default`, mà chỗ này lúc đầu trống.
impl<T> Default for Lasting<T> {
    fn default() -> Self {
        Lasting { value: OnceLock::new(), turn: Arc::default() }
    }
}

impl<T: Clone + Send + Sync + 'static> Lasting<T> {
    /// Kết quả đã có, hay làm `work`. Lỗi không được nhớ: người chờ kế tiếp làm lại.
    pub(crate) async fn get<W>(self: &Arc<Self>, work: impl FnOnce() -> W) -> Result<T, Error>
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
        let (place, work) = (self.clone(), work());
        let task = tokio::spawn(async move {
            // Nhả lượt khi xong, kể cả khi `work` panic.
            let _turn = turn;
            let value = work.await?;
            Ok(place.value.get_or_init(|| value).clone())
        });
        task.await.map_err(Error::internal)?
    }
}
