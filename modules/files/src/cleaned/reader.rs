//! Đọc một nội dung ở nơi lưu theo vị trí mà không giữ cả file: một luồng đang mở, đi tới bằng cách bỏ qua (gần) hay mở
//! lại từ chỗ mới (xa, hay lùi). Bộ đọc định dạng ảnh và luồng phát bản sạch dùng chung.

use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::unstable::storage::{Storage as _, TenantStorage};
use bytes::{Buf as _, Bytes, BytesMut};
use futures_util::StreamExt as _;

/// Vì sao không dựng được bản sạch.
#[derive(Debug)]
pub(crate) enum Stop {
    /// Nội dung này không làm sạch được (định dạng không hỗ trợ, file hỏng, vượt giới hạn): kết quả không đổi khi thử lại.
    Refused(&'static str),
    /// Lỗi nơi lưu: thử lại được.
    Failed(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Stop::Failed(error)
    }
}

pub(crate) type Step<T> = Result<T, Stop>;

pub(crate) fn refuse<T>(reason: &'static str) -> Step<T> {
    Err(Stop::Refused(reason))
}

/// Đi tới không quá chừng này byte thì đọc bỏ; xa hơn thì mở lại (với S3 mỗi lần mở là một request).
const SKIP_WITHIN: u64 = 512 * 1024;
/// Khối liền lớn nhất được đọc vào bộ nhớ một lần.
pub(crate) const BLOCK_MAX: usize = 8 * 1024 * 1024;

enum Source {
    Stored {
        store: TenantStorage,
        key: String,
    },
    /// Nội dung đã nằm trong bộ nhớ (ảnh nhúng trong SVG, test).
    Memory(Bytes),
}

pub(crate) struct Reader {
    source: Source,
    size: u64,
    /// Luồng đang mở; mảnh kế của nó bắt đầu ngay sau `chunk`.
    stream: Option<ByteStream>,
    /// Byte đã đọc mà chưa dùng, bắt đầu ở `position`.
    chunk: Bytes,
    position: u64,
    /// Số byte còn được kéo từ nguồn.
    budget: u64,
}

impl Reader {
    /// Nội dung `key` (`size` byte) của `store`.
    pub(crate) fn stored(store: TenantStorage, key: String, size: u64) -> Self {
        Self::over(Source::Stored { store, key }, size)
    }

    pub(crate) fn memory(content: Bytes) -> Self {
        let size = content.len() as u64;
        Self::over(Source::Memory(content), size)
    }

    fn over(source: Source, size: u64) -> Self {
        Reader { source, size, stream: None, chunk: Bytes::new(), position: 0, budget: u64::MAX }
    }

    /// Kéo tối đa `bytes` byte từ nguồn, quá thì [`Stop::Refused`]: file lớn không giữ request mãi.
    pub(crate) fn within(mut self, bytes: u64) -> Self {
        self.budget = bytes;
        self
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn position(&self) -> u64 {
        self.position
    }

    /// Đặt vị trí đọc kế (có thể quá cuối: lần đọc sau thấy hết nội dung).
    pub(crate) async fn seek(&mut self, to: u64) -> Step<()> {
        let ahead = to.checked_sub(self.position);
        if let Some(ahead) = ahead.filter(|ahead| *ahead <= self.chunk.len() as u64) {
            // `ahead` không quá độ dài của `chunk` nên vừa `usize`.
            self.chunk.advance(ahead as usize);
            self.position = to;
            return Ok(());
        }
        let near = ahead.is_some_and(|ahead| ahead <= SKIP_WITHIN) && self.stream.is_some();
        if near && to <= self.size {
            while self.position < to {
                self.fill().await?;
                if self.chunk.is_empty() {
                    break;
                }
                let step = (to - self.position).min(self.chunk.len() as u64);
                self.chunk.advance(step as usize);
                self.position += step;
            }
            return Ok(());
        }
        self.stream = None;
        self.chunk = Bytes::new();
        self.position = to;
        Ok(())
    }

    /// Bảo đảm `chunk` có byte, trừ khi đã hết nội dung.
    async fn fill(&mut self) -> Step<()> {
        while self.chunk.is_empty() && self.position < self.size {
            if self.stream.is_none() {
                match &self.source {
                    Source::Memory(content) => {
                        let start = usize::try_from(self.position).unwrap_or(usize::MAX);
                        self.chunk = content.slice(start.min(content.len())..);
                        return Ok(());
                    }
                    Source::Stored { store, key } => {
                        let stored = store.get_range(key, self.position..self.size).await?;
                        let stored = stored.ok_or_else(|| {
                            Error::internal(format!("the content `{key}` is missing from storage"))
                        })?;
                        self.stream = Some(stored.content);
                    }
                }
            }
            let next = match &mut self.stream {
                Some(stream) => stream.next().await,
                None => None,
            };
            match next {
                Some(chunk) => {
                    let mut chunk = chunk?;
                    // Nguồn dài hơn cỡ đã ghi: không bao giờ đưa ra byte ngoài cỡ đó.
                    let left = usize::try_from(self.size - self.position).unwrap_or(usize::MAX);
                    chunk.truncate(left);
                    self.budget = match self.budget.checked_sub(chunk.len() as u64) {
                        Some(budget) => budget,
                        None => return refuse("it is too large"),
                    };
                    self.chunk = chunk;
                }
                None => {
                    // Ngắn hơn cỡ đã ghi: nơi lưu bị đổi từ bên ngoài.
                    return Err(Error::internal("stored content is shorter than recorded").into());
                }
            }
        }
        Ok(())
    }

    /// Mảnh kế, tối đa `most` byte; rỗng khi hết nội dung.
    pub(crate) async fn next(&mut self, most: u64) -> Step<Bytes> {
        self.fill().await?;
        let take = most.min(self.chunk.len() as u64) as usize;
        let bytes = self.chunk.split_to(take);
        self.position += take as u64;
        Ok(bytes)
    }

    /// Byte kế; `None` khi hết nội dung.
    pub(crate) async fn byte(&mut self) -> Step<Option<u8>> {
        if self.chunk.is_empty() {
            self.fill().await?;
        }
        let byte = self.chunk.first().copied();
        if byte.is_some() {
            self.chunk.advance(1);
            self.position += 1;
        }
        Ok(byte)
    }

    /// Đúng `length` byte (tối đa [`BLOCK_MAX`]); thiếu thì từ chối.
    pub(crate) async fn exact(&mut self, length: u64) -> Step<Bytes> {
        // Kiểm trước khi cấp phát: độ dài đọc từ file là của người lạ.
        if length > self.size.saturating_sub(self.position) {
            return refuse("it is cut short");
        }
        if length > BLOCK_MAX as u64 {
            return refuse("one of its blocks is too large");
        }
        let first = self.next(length).await?;
        if first.len() as u64 == length {
            return Ok(first);
        }
        let mut whole = BytesMut::with_capacity(length as usize);
        whole.extend_from_slice(&first);
        while (whole.len() as u64) < length {
            let more = self.next(length - whole.len() as u64).await?;
            if more.is_empty() {
                return refuse("it is cut short");
            }
            whole.extend_from_slice(&more);
        }
        Ok(whole.freeze())
    }
}
