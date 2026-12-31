//! Bản sạch của một nội dung, mô tả bằng danh sách mảnh lấy từ bản gốc và vài byte thay thế: phát ra được nguyên bản hay
//! từng đoạn (`Range`) mà không lưu bản thứ hai, không giữ cả file trong bộ nhớ.

use std::ops::Range;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use bytes::Bytes;
use futures_util::StreamExt as _;
use sha2::{Digest as _, Sha256};

use super::lasting::{Lasting, Leftover, Owner};
use super::reader::{Reader, Step, Stop, refuse};

/// Số mảnh tối đa: file dựng để có hàng triệu mảnh vụn thì từ chối thay vì giữ chúng trong bộ nhớ.
const PIECES_MAX: usize = 50_000;
/// Tổng byte thay thế tối đa của một bản sạch: chúng nằm trong bộ nhớ suốt lúc phát, và phải vừa chỗ nhớ (`REMEMBERED_WEIGHT`)
/// để mọi lượt phát của một ảnh dùng chung một bản.
const INSERTED_MAX: u64 = 24 * 1024 * 1024;
const REWRITTEN: &str = "too much of it would have to be rewritten";
/// Mảnh gửi đi lớn nhất.
const CHUNK: u64 = 64 * 1024;
static ZEROS: [u8; CHUNK as usize] = [0; CHUNK as usize];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// Byte của bản gốc.
    Source(Range<u64>),
    Bytes(Bytes),
    /// Từng này byte 0 (chỗ của metadata trong định dạng trỏ bằng vị trí, nơi không cắt được).
    Zeros(u64),
}

impl Piece {
    fn length(&self) -> u64 {
        match self {
            Piece::Source(range) => range.end - range.start,
            Piece::Bytes(bytes) => bytes.len() as u64,
            Piece::Zeros(length) => *length,
        }
    }
}

/// Bản sạch của một nội dung.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    pieces: Vec<Piece>,
    size: u64,
    inserted: u64,
    sha256: Arc<Lasting<String>>,
}

impl Plan {
    /// Thêm byte `range` của bản gốc.
    pub(crate) fn keep(&mut self, range: Range<u64>) -> Step<()> {
        if range.start >= range.end {
            return Ok(());
        }
        self.size += range.end - range.start;
        if let Some(Piece::Source(last)) = self.pieces.last_mut()
            && last.end == range.start
        {
            last.end = range.end;
            return Ok(());
        }
        self.push(Piece::Source(range))
    }

    pub(crate) fn insert(&mut self, bytes: impl Into<Bytes>) -> Step<()> {
        let bytes = bytes.into();
        if bytes.is_empty() {
            return Ok(());
        }
        self.size += bytes.len() as u64;
        self.inserted += bytes.len() as u64;
        if self.inserted > INSERTED_MAX {
            return refuse(REWRITTEN);
        }
        self.push(Piece::Bytes(bytes))
    }

    /// Thêm `length` byte 0.
    pub(crate) fn zeros(&mut self, length: u64) -> Step<()> {
        if length == 0 {
            return Ok(());
        }
        self.size += length;
        self.push(Piece::Zeros(length))
    }

    fn push(&mut self, piece: Piece) -> Step<()> {
        if self.pieces.len() >= PIECES_MAX {
            return refuse("it is made of too many fragments");
        }
        self.pieces.push(piece);
        Ok(())
    }

    /// Đặt `bytes` trước mọi thứ đã thêm (header mang độ dài của phần sau).
    pub(crate) fn lead(&mut self, bytes: Vec<u8>) {
        self.size += bytes.len() as u64;
        self.pieces.insert(0, Piece::Bytes(bytes.into()));
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Bản sạch chính là bản gốc `size` byte.
    pub(crate) fn is_whole(&self, size: u64) -> bool {
        self.size == size && self.pieces.iter().all(|piece| matches!(piece, Piece::Source(_)))
    }

    /// Bộ nhớ bản mô tả chiếm (để giới hạn chỗ nhớ đệm).
    pub(crate) fn weight(&self) -> usize {
        self.pieces
            .iter()
            .map(|piece| match piece {
                Piece::Bytes(bytes) => size_of::<Piece>() + bytes.len(),
                _ => size_of::<Piece>(),
            })
            .sum()
    }

    /// Byte `range` của bản sạch, đọc dần từ `reader` (bản gốc).
    pub(crate) fn stream(self: Arc<Self>, reader: Reader, range: Range<u64>) -> ByteStream {
        let end = range.end.min(self.size);
        // Mảnh chứa byte đầu, và vị trí của nó trong mảnh.
        let (mut index, mut within) = (0, range.start);
        while let Some(piece) = self.pieces.get(index)
            && within >= piece.length()
        {
            within -= piece.length();
            index += 1;
        }
        let state =
            Sending { plan: self, reader, index, within, left: end.saturating_sub(range.start) };
        futures_util::stream::unfold(Some(state), |state| async move {
            let mut state = state?;
            match state.next().await {
                Ok(Some(bytes)) => Some((Ok(bytes), Some(state))),
                Ok(None) => None,
                Err(error) => Some((Err(error), None)),
            }
        })
        .boxed()
    }

    /// SHA-256 (hex) của bản sạch; đọc hết nội dung lần đầu được hỏi.
    pub(crate) async fn sha256(
        self: &Arc<Self>,
        reader: Reader,
        leftover: &Leftover,
        owner: Owner,
    ) -> Result<String, Error> {
        let plan = self.clone();
        let digest = self.sha256.get(leftover, owner, || async move {
            let mut hasher = Sha256::new();
            let whole = 0..plan.size;
            let mut content = plan.stream(reader, whole);
            let mut work = 0;
            while let Some(chunk) = content.next().await {
                let chunk = chunk?;
                hasher.update(&chunk);
                // Phần toàn byte 0 không đọc gì nên không bao giờ phải chờ: tự nhường thread.
                work += chunk.len();
                if work >= 1024 * 1024 {
                    work = 0;
                    tokio::task::yield_now().await;
                }
            }
            Ok(crate::uploads::hex(&hasher.finalize()))
        });
        digest.await
    }

    /// Cả bản sạch của một nội dung nằm trong bộ nhớ.
    pub(crate) fn apply(&self, source: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for piece in &self.pieces {
            match piece {
                Piece::Source(range) => {
                    let at = |place: u64| usize::try_from(place).unwrap_or(usize::MAX);
                    out.extend_from_slice(
                        source.get(at(range.start)..at(range.end)).unwrap_or_default(),
                    );
                }
                Piece::Bytes(bytes) => out.extend_from_slice(bytes),
                Piece::Zeros(length) => {
                    out.resize(out.len() + usize::try_from(*length).unwrap_or_default(), 0);
                }
            }
        }
        out
    }
}

/// Một lần phát bản sạch.
struct Sending {
    plan: Arc<Plan>,
    reader: Reader,
    index: usize,
    within: u64,
    left: u64,
}

impl Sending {
    async fn next(&mut self) -> Result<Option<Bytes>, Error> {
        loop {
            let Some(piece) = self.plan.pieces.get(self.index).filter(|_| self.left > 0) else {
                return Ok(None);
            };
            let rest = piece.length() - self.within;
            if rest == 0 {
                self.index += 1;
                self.within = 0;
                continue;
            }
            let most = rest.min(self.left).min(CHUNK);
            let bytes = match piece {
                Piece::Source(range) => {
                    let read = async {
                        self.reader.seek(range.start + self.within).await?;
                        self.reader.next(most).await
                    };
                    let bytes = read.await.map_err(|stop| match stop {
                        Stop::Failed(error) => error,
                        Stop::Refused(reason) => Error::internal(reason),
                    })?;
                    if bytes.is_empty() {
                        return Err(Error::internal("stored content is shorter than recorded"));
                    }
                    bytes
                }
                Piece::Bytes(bytes) => {
                    let start = self.within as usize;
                    bytes.slice(start..start + most as usize)
                }
                Piece::Zeros(_) => Bytes::from_static(&ZEROS[..most as usize]),
            };
            self.within += bytes.len() as u64;
            self.left -= bytes.len() as u64;
            return Ok(Some(bytes));
        }
    }
}

/// Bản sạch GIỮ NGUYÊN vị trí của mọi byte, cho định dạng trỏ bằng vị trí trong file (TIFF, HEIC / AVIF, ICO): chỉ byte đã
/// nêu là cần mới được giữ, mọi chỗ khác thành 0. Thứ tự ưu tiên: ghi đè, rồi bỏ, rồi giữ.
#[derive(Debug, Default)]
pub(crate) struct InPlace {
    keeps: Vec<Range<u64>>,
    drops: Vec<Range<u64>>,
    writes: Vec<(u64, Bytes)>,
    /// Tổng byte của `writes`.
    written: u64,
}

/// Số khoảng tối đa mỗi loại.
const RANGES_MAX: usize = 250_000;
/// Hai khoảng giữ cách nhau ít hơn chừng này byte là liền nhau: byte đệm căn lề giữa hai khối ảnh.
const PADDING: u64 = 4;

impl InPlace {
    pub(crate) fn keep(&mut self, range: Range<u64>) -> Step<()> {
        Self::add(&mut self.keeps, range)
    }

    pub(crate) fn drop(&mut self, range: Range<u64>) -> Step<()> {
        Self::add(&mut self.drops, range)
    }

    /// Phần đã bỏ có lấn vào `pictures` không: bỏ nó là ảnh mất hình. Hỏi trước khi bỏ metadata BÊN TRONG từng khối ảnh.
    pub(crate) fn spoils(&self, pictures: &[Range<u64>]) -> bool {
        touching(&self.drops, pictures)
    }

    pub(super) fn add(ranges: &mut Vec<Range<u64>>, range: Range<u64>) -> Step<()> {
        if range.start >= range.end {
            return Ok(());
        }
        if let Some(last) = ranges.last_mut()
            && last.end == range.start
        {
            last.end = range.end;
            return Ok(());
        }
        if ranges.len() >= RANGES_MAX {
            return refuse("it is made of too many fragments");
        }
        ranges.push(range);
        Ok(())
    }

    /// Thay byte từ `at` bằng `bytes`.
    pub(crate) fn write(&mut self, at: u64, bytes: impl Into<Bytes>) -> Step<()> {
        let bytes = bytes.into();
        if self.writes.len() >= PIECES_MAX {
            return refuse("it is made of too many fragments");
        }
        // Kiểm ngay lúc thêm: file nhỏ có hàng nghìn thư mục chồng nhau không được giữ lại hàng chục MiB trước khi bị từ chối.
        self.written += bytes.len() as u64;
        if self.written > INSERTED_MAX {
            return refuse(REWRITTEN);
        }
        if !bytes.is_empty() {
            self.writes.push((at, bytes));
        }
        Ok(())
    }

    /// Bản sạch của `size` byte đầu của bản gốc.
    pub(crate) fn plan(mut self, size: u64) -> Step<Plan> {
        self.writes.sort_by_key(|(at, _)| *at);
        let mut free = 0;
        for (at, bytes) in &self.writes {
            let end = at.checked_add(bytes.len() as u64).filter(|end| *end <= size);
            let Some(end) = end.filter(|_| *at >= free) else {
                // Hai cấu trúc chồng lên nhau: file dựng sai, không đoán.
                return refuse("its structure overlaps itself");
            };
            free = end;
            self.drops.push(*at..end);
        }
        let keeps = merged(self.keeps, PADDING);
        let drops = merged(self.drops, 0);
        let mut plan = Plan::default();
        let mut writes = self.writes.into_iter().peekable();
        let mut at = 0;
        // `at` tới `upto`: ghi các khối thay thế nằm trong đó, phần còn lại là 0.
        let mut blank = |plan: &mut Plan, at: &mut u64, upto: u64| -> Step<()> {
            while let Some((start, bytes)) = writes.next_if(|(start, _)| *start < upto) {
                plan.zeros(start - *at)?;
                *at = start + bytes.len() as u64;
                plan.insert(bytes)?;
            }
            plan.zeros(upto - *at)?;
            *at = upto;
            Ok(())
        };
        let mut dropped = drops.into_iter().peekable();
        for keep in keeps {
            let (mut start, end) = (keep.start.min(size), keep.end.min(size));
            while start < end {
                while dropped.next_if(|drop| drop.end <= start).is_some() {}
                let kept = match dropped.peek() {
                    Some(drop) if drop.start <= start => {
                        start = drop.end;
                        continue;
                    }
                    Some(drop) => drop.start.min(end),
                    None => end,
                };
                blank(&mut plan, &mut at, start)?;
                plan.keep(start..kept)?;
                at = kept;
                start = kept;
            }
        }
        blank(&mut plan, &mut at, size)?;
        Ok(plan)
    }
}

/// Có khoảng nào của `some` chồng lên khoảng nào của `others` không.
pub(super) fn touching(some: &[Range<u64>], others: &[Range<u64>]) -> bool {
    let others = merged(others.to_vec(), 0);
    some.iter().any(|one| {
        let near = others.partition_point(|other| other.end <= one.start);
        others.get(near).is_some_and(|other| other.start < one.end)
    })
}

/// Có hai khoảng KHÁC nhau của `ranges` chồng lên nhau không. Phần nối đuôi của ảnh này khi đó là hình của ảnh kia.
pub(super) fn crossed(ranges: &[Range<u64>]) -> bool {
    let mut ranges: Vec<_> = ranges.iter().map(|range| (range.start, range.end)).collect();
    ranges.sort_unstable();
    ranges.dedup();
    ranges.windows(2).any(|pair| pair[1].0 < pair[0].1)
}

/// `ranges` theo thứ tự, không chồng nhau; hai khoảng cách nhau không quá `slack` byte thì nối liền.
pub(super) fn merged(mut ranges: Vec<Range<u64>>, slack: u64) -> Vec<Range<u64>> {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut out: Vec<Range<u64>> = Vec::new();
    for range in ranges {
        match out.last_mut() {
            Some(last) if range.start <= last.end.saturating_add(slack) => {
                last.end = last.end.max(range.end);
            }
            _ => out.push(range),
        }
    }
    out
}
