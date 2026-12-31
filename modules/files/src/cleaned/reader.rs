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

/// Đi tới không xa thì đọc bỏ; xa hơn thì mở lại (với S3 mỗi lần mở là một request, lâu bằng đọc vài MiB). "Không xa" là 1/64
/// của file trong hai mức này: đi hết một file tới 256 MiB, dù dừng ở bao nhiêu chỗ, tốn không quá chừng 64 lần mở.
const SKIP_WITHIN: std::ops::RangeInclusive<u64> = 512 * 1024..=4 * 1024 * 1024;
/// Khối liền lớn nhất được đọc vào bộ nhớ một lần.
pub(crate) const BLOCK_MAX: usize = 8 * 1024 * 1024;
/// Một lần mở lại nguồn tính bằng đọc chừng này byte.
const OPEN_COST: u64 = 256 * 1024;
/// Nội dung trong bộ nhớ được đưa ra từng mảnh cỡ này.
const CHUNK: usize = 64 * 1024;
/// Làm chừng này công việc thì nhường thread một lần: đọc từ bộ nhớ không bao giờ phải chờ, nên không nhường thì request khác
/// đứng yên và hạn của request không cắt được.
const YIELD_EVERY: u64 = 1024 * 1024;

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
    /// Công việc còn được làm, tính bằng byte: byte lấy từ nguồn, lần mở, byte phải tính mà không đọc.
    budget: u64,
    /// Công việc đã làm từ lần nhường thread gần nhất.
    busy: u64,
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

    /// Nội dung khai `size` byte mà nơi lưu chỉ đưa được `content`.
    #[cfg(test)]
    pub(crate) fn broken(content: Bytes, size: u64) -> Self {
        let stream: ByteStream = futures_util::stream::iter([Ok(content)]).boxed();
        Self { stream: Some(stream), ..Self::over(Source::Memory(Bytes::new()), size) }
    }

    fn over(source: Source, size: u64) -> Self {
        Reader {
            source,
            size,
            stream: None,
            chunk: Bytes::new(),
            position: 0,
            budget: u64::MAX,
            busy: 0,
        }
    }

    /// Làm tối đa `work` byte công việc, quá thì [`Stop::Refused`]: file dựng để đọc đi đọc lại một chỗ không giữ máy chủ mãi.
    pub(crate) fn within(mut self, work: u64) -> Self {
        self.budget = work;
        self
    }

    /// Bộ đọc của `content` nhúng trong nội dung này: chung một ngân sách, trả lại phần còn lại bằng [`Self::resume`].
    pub(crate) fn inside(&self, content: Bytes) -> Self {
        let mut inner = Self::memory(content).within(self.budget);
        inner.busy = self.busy;
        inner
    }

    pub(crate) fn resume(&mut self, inner: &Reader) {
        self.budget = inner.budget;
        self.busy = inner.busy;
    }

    /// Trừ `work` byte công việc vào ngân sách, thỉnh thoảng nhường thread.
    pub(crate) async fn spend(&mut self, work: u64) -> Step<()> {
        self.budget = match self.budget.checked_sub(work) {
            Some(budget) => budget,
            None => return refuse("reading it takes far more work than its size explains"),
        };
        self.busy += work;
        if self.busy >= YIELD_EVERY {
            self.busy = 0;
            tokio::task::yield_now().await;
        }
        Ok(())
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
        let within = (self.size / 64).clamp(*SKIP_WITHIN.start(), *SKIP_WITHIN.end());
        let near = ahead.is_some_and(|ahead| ahead <= within) && self.stream.is_some();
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
                        let start = start.min(content.len());
                        let end = content.len().min(start.saturating_add(CHUNK));
                        let chunk = content.slice(start..end);
                        self.spend(chunk.len() as u64).await?;
                        self.chunk = chunk;
                        return Ok(());
                    }
                    Source::Stored { store, key } => {
                        let stored = store.get_range(key, self.position..self.size).await?;
                        let stored = stored.ok_or_else(|| {
                            Error::internal(format!("the content `{key}` is missing from storage"))
                        })?;
                        self.stream = Some(stored.content);
                        self.spend(OPEN_COST).await?;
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
                    self.spend(chunk.len() as u64).await?;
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

    /// Mảnh kế mà KHÔNG đi qua nó, tối đa `most` byte; rỗng khi hết nội dung. Dành cho chỗ tìm một dấu trong mảnh rồi đọc tiếp từ dấu
    /// đó: lùi lại trong mảnh đã lấy ra ([`Self::next`]) là phải mở lại nguồn.
    pub(crate) async fn peek(&mut self, most: u64) -> Step<Bytes> {
        self.fill().await?;
        // Chép `Bytes` chỉ là thêm một người cùng giữ, không chép nội dung.
        Ok(self.chunk.slice(..most.min(self.chunk.len() as u64) as usize))
    }

    /// Mảnh kế, tối đa `most` byte; rỗng khi hết nội dung.
    pub(crate) async fn next(&mut self, most: u64) -> Step<Bytes> {
        self.fill().await?;
        let take = most.min(self.chunk.len() as u64) as usize;
        let bytes = self.chunk.split_to(take);
        self.position += take as u64;
        Ok(bytes)
    }

    /// Trả lại `bytes`, vừa lấy ra ngay trước chỗ đang đọc: xem đầu file rồi đọc lại từ đầu mà không phải mở lại nguồn.
    pub(crate) fn put_back(&mut self, bytes: Bytes) {
        self.position -= bytes.len() as u64;
        self.chunk = match self.chunk.is_empty() {
            true => bytes,
            false => [bytes, self.chunk.clone()].concat().into(),
        };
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
        self.block(length, BLOCK_MAX as u64).await
    }

    /// Như [`Self::exact`], tối đa `most` byte.
    pub(crate) async fn block(&mut self, length: u64, most: u64) -> Step<Bytes> {
        // Kiểm trước khi cấp phát: độ dài đọc từ file là của người lạ.
        if length > self.size.saturating_sub(self.position) {
            return refuse("it is cut short");
        }
        if length > most {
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
