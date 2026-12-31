//! TIFF và BigTIFF: mọi thứ trỏ bằng vị trí trong file nên bản sạch giữ nguyên vị trí. Chỉ thẻ cần để hiện ảnh được giữ; khối
//! ảnh và giá trị của các thẻ đó được giữ, mọi byte khác (EXIF, GPS, XMP, IPTC, toạ độ bản đồ, chú thích, dữ liệu hãng máy,
//! phần không thẻ nào trỏ tới) thành 0. Ảnh thô của máy ảnh (DNG, CR2, NEF…) bị từ chối: bỏ thẻ riêng thì không mở được nữa.

//!
//! Thư mục của các trang nằm rải khắp file, mỗi thư mục trỏ tới vài mảng ở gần nó; mà mỗi lần đọc lùi ở S3 là một request. Nên
//! phần quanh thư mục được đọc theo khối và nhớ lại ([`Source`]), còn khối ảnh phải xem bên trong thì để dành rồi đọc một lượt
//! theo thứ tự trong file.

use std::collections::{HashSet, VecDeque};
use std::ops::Range;

use bytes::{Bytes, BytesMut};

use super::bytes::{Endian, Slice};
use super::plan::{InPlace, Plan, crossed, touching};
use super::reader::{Reader, Step, Stop, refuse};
use super::{boxes, jpeg, webp};

const DIRECTORIES_MAX: usize = 1000;
const TOO_MANY: &str = "a TIFF image can hold at most 1000 pages and smaller copies of them";
const ENTRIES_MAX: u64 = 4096;
/// Số khối ảnh (strip / tile) tối đa của một thư mục.
const STRIPS_MAX: u64 = 250_000;
/// Số khối ảnh phải xem bên trong của cả file.
const INNER_MAX: usize = 500_000;
/// Cỡ một khối đọc, và số khối được nhớ.
const BLOCK: u64 = 64 * 1024;
const BLOCKS_KEPT: usize = 32;

const COMPRESSION: u16 = 259;
const PHOTOMETRIC: u16 = 262;
const STRIP_OFFSETS: u16 = 273;
const STRIP_BYTES: u16 = 279;
const TILE_OFFSETS: u16 = 324;
const TILE_BYTES: u16 = 325;
const SUB_DIRECTORIES: u16 = 330;
const EXIF_DIRECTORY: u16 = 34665;
const GPS_DIRECTORY: u16 = 34853;
const INTEROP_DIRECTORY: u16 = 40965;
const JPEG_TABLES: u16 = 347;
const DNG_VERSION: u16 = 50706;

/// Thẻ mô tả cách đọc điểm ảnh, hướng xoay, độ phân giải và màu.
const KEPT: [u16; 60] = [
    254,
    255,
    256,
    257,
    258,
    COMPRESSION,
    PHOTOMETRIC,
    263,
    264,
    265,
    266,
    STRIP_OFFSETS,
    274,
    277,
    278,
    STRIP_BYTES,
    280,
    281,
    282,
    283,
    284,
    286,
    287,
    290,
    291,
    292,
    293,
    296,
    297,
    301,
    317,
    318,
    319,
    320,
    321,
    322,
    323,
    TILE_OFFSETS,
    TILE_BYTES,
    326,
    327,
    328,
    SUB_DIRECTORIES,
    332,
    334,
    336,
    338,
    339,
    340,
    341,
    342,
    JPEG_TABLES,
    529,
    530,
    531,
    532,
    // Ảnh nhiều lát: số lát của ảnh và của một khối.
    32997,
    32998,
    34675,
    // Lớp nén thêm bên ngoài LERC: thiếu nó thì không giải nén được.
    50674,
];

/// Kiểu nén mà dữ liệu chỉ là điểm ảnh: không nén, CCITT, LZW, Deflate, PackBits, ThunderScan, Pixar, SGI, LERC, LZMA, Zstandard.
const PLAIN: [u64; 18] = [
    1, 2, 3, 4, 5, 8, 32766, 32771, 32773, 32809, 32908, 32909, 32946, 34676, 34677, 34887, 34925,
    50000,
];

/// Dạng của dữ liệu là một file ảnh riêng, có thể mang metadata của chính nó.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Inner {
    /// Bảng JPEG dùng chung, không có ảnh.
    Tables,
    Jpeg,
    Webp,
    Jpeg2000,
}

impl Inner {
    /// Dạng của khối ảnh nén kiểu `compression`; `None`: dữ liệu chỉ là điểm ảnh.
    fn of(compression: u64) -> Step<Option<Self>> {
        Ok(match compression {
            7 => Some(Inner::Jpeg),
            50001 => Some(Inner::Webp),
            33003 | 33005 | 34712 => Some(Inner::Jpeg2000),
            plain if PLAIN.contains(&plain) => None,
            _ => return refuse("its compression is not supported"),
        })
    }

    /// Phần phải xoá của dữ liệu ở `range`.
    async fn payloads(self, reader: &mut Reader, range: Range<u64>) -> Step<Vec<Range<u64>>> {
        match self {
            Inner::Tables => Ok(jpeg::tables(reader, range).await?.payloads),
            Inner::Jpeg => Ok(jpeg::scan(reader, range).await?.payloads),
            Inner::Webp => webp::payloads(reader, range).await,
            Inner::Jpeg2000 => boxes::codestream(reader, range).await,
        }
    }
}

/// Bộ đọc nhớ các khối vừa đọc.
struct Source<'a> {
    reader: &'a mut Reader,
    /// Vị trí đầu và nội dung của khối, khối dùng gần nhất ở cuối.
    recent: VecDeque<(u64, Bytes)>,
}

impl Source<'_> {
    fn size(&self) -> u64 {
        self.reader.size()
    }

    /// Byte `range` của file.
    async fn bytes(&mut self, range: Range<u64>) -> Step<Bytes> {
        if range.start > range.end || range.end > self.size() {
            return refuse("it points outside itself");
        }
        let length = range.end - range.start;
        // Đọc lại từ chỗ nhớ cũng là công việc: file dựng để bắt đọc đi đọc lại một chỗ vẫn phải hết ngân sách.
        self.reader.spend(length + 64).await?;
        let mut whole = BytesMut::new();
        let mut at = range.start;
        while at < range.end {
            let first = at - at % BLOCK;
            let block = self.block(first).await?;
            let end = range.end.min(first + BLOCK);
            // Cả hai không quá cỡ của `block` nên vừa `usize`.
            let part = block.slice((at - first) as usize..(end - first) as usize);
            if part.len() as u64 == length {
                return Ok(part);
            }
            whole.extend_from_slice(&part);
            at = end;
        }
        Ok(whole.freeze())
    }

    /// Khối bắt đầu ở `first`.
    async fn block(&mut self, first: u64) -> Step<Bytes> {
        let held = self.recent.iter().rposition(|(start, _)| *start == first);
        let block = match held.and_then(|index| self.recent.remove(index)) {
            Some((_, block)) => block,
            None => {
                self.reader.seek(first).await?;
                self.reader.exact(BLOCK.min(self.size() - first)).await?
            }
        };
        if self.recent.len() >= BLOCKS_KEPT {
            self.recent.pop_front();
        }
        self.recent.push_back((first, block.clone()));
        Ok(block)
    }
}

/// Cách ghi số của file.
#[derive(Clone, Copy)]
struct Layout {
    endian: Endian,
    big: bool,
}

impl Layout {
    /// Độ rộng của một vị trí.
    fn word(self) -> usize {
        if self.big { 8 } else { 4 }
    }

    fn entry(self) -> u64 {
        if self.big { 20 } else { 12 }
    }

    fn count(self) -> u64 {
        if self.big { 8 } else { 2 }
    }

    fn read(self, bytes: &[u8]) -> Slice<'_> {
        Slice { bytes, endian: self.endian }
    }

    fn write(self, value: u64, width: usize) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let mut bytes = bytes[8 - width..].to_vec();
        if self.endian == Endian::Little {
            bytes.reverse();
        }
        bytes
    }
}

/// Một thẻ của thư mục.
struct Entry {
    tag: u16,
    /// Byte của thẻ trong file.
    raw: Vec<u8>,
    /// Độ rộng của một giá trị; `None`: kiểu lạ.
    width: Option<u64>,
    count: u64,
    /// Nơi giá trị nằm.
    values: Range<u64>,
    /// Giá trị nằm ngoài thẻ.
    outside: bool,
}

struct Directory {
    entries: Vec<Entry>,
    next: u64,
    /// Cả khối thư mục.
    range: Range<u64>,
}

pub(crate) async fn plan(reader: &mut Reader) -> Step<Plan> {
    let size = reader.size();
    let mut source = Source { reader, recent: VecDeque::new() };
    let head = source.bytes(0..8).await?;
    let Some(endian) = Endian::of(&head) else { return refuse("it is not a TIFF image") };
    let read = Slice { bytes: &head, endian };
    let big = match read.u16(2) {
        Some(42) => false,
        Some(43) => true,
        _ => return refuse("it is not a TIFF image"),
    };
    let layout = Layout { endian, big };
    let mut edit = InPlace::default();
    let first = if big {
        let more = source.bytes(8..16).await?;
        edit.keep(0..16)?;
        layout.read(&more).number(0, 8)
    } else {
        edit.keep(0..8)?;
        read.number(4, 4)
    };
    let mut pending = vec![first.unwrap_or_default()];
    let mut seen = HashSet::new();
    let mut pictured = false;
    let (mut plain, mut inner) = (Vec::new(), Vec::new());
    while let Some(at) = pending.pop() {
        if at == 0 {
            continue;
        }
        // Chuỗi thư mục vòng lại chính nó: mỗi thư mục chỉ đọc một lần.
        if !seen.insert(at) {
            continue;
        }
        if seen.len() > DIRECTORIES_MAX {
            return refuse(TOO_MANY);
        }
        let directory = directory(&mut source, layout, at).await?;
        pending.push(directory.next);
        let mut found =
            Found { edit: &mut edit, pending: &mut pending, plain: &mut plain, inner: &mut inner };
        pictured |= clean(&mut source, layout, &directory, &mut found).await?;
    }
    if !pictured {
        return refuse("it holds no picture");
    }
    // Vd con trỏ EXIF cũ trỏ vào giữa điểm ảnh: không biết chỗ đó là metadata hay là hình.
    let ranges: Vec<_> = inner.iter().map(|(range, _)| range.clone()).collect();
    let spoiled = edit.spoils(&plain) || edit.spoils(&ranges);
    // Phần nối đuôi của một khối nén bị xoá, nên khối đó không được trùm lên thứ khác được giữ.
    if spoiled || crossed(&ranges) || touching(&ranges, &plain) {
        return refuse("its structure overlaps itself");
    }
    // Vài phần mềm dùng chung một khối cho nhiều chỗ giống nhau: đọc một lần.
    inner.sort_unstable_by_key(|(range, kind): &(Range<u64>, Inner)| {
        (range.start, range.end, *kind)
    });
    inner.dedup();
    for (range, kind) in inner {
        for payload in kind.payloads(source.reader, range).await? {
            edit.drop(payload)?;
        }
    }
    edit.plan(size)
}

/// Đọc thư mục ở `at`.
async fn directory(source: &mut Source<'_>, layout: Layout, at: u64) -> Step<Directory> {
    let count = source.bytes(at..at.saturating_add(layout.count())).await?;
    let count = layout.read(&count).number(0, count.len()).unwrap_or_default();
    if count > ENTRIES_MAX {
        return refuse("it is made of too many fragments");
    }
    let table = at + layout.count();
    let end = table + count * layout.entry() + layout.word() as u64;
    let block = source.bytes(table..end).await?;
    let mut entries = Vec::new();
    for (index, raw) in block.chunks_exact(layout.entry() as usize).take(count as usize).enumerate()
    {
        let read = layout.read(raw);
        let word = layout.word();
        let kind = read.u16(2).unwrap_or_default();
        let count = read.number(4, word).unwrap_or_default();
        let width = match kind {
            1 | 2 | 6 | 7 => Some(1),
            3 | 8 => Some(2),
            4 | 9 | 11 | 13 => Some(4),
            5 | 10 | 12 | 16 | 17 | 18 => Some(8),
            _ => None,
        };
        let inline = table + index as u64 * layout.entry() + 4 + word as u64;
        let length = width.and_then(|width: u64| width.checked_mul(count)).unwrap_or(u64::MAX);
        let outside = length > word as u64;
        let values = if outside {
            let start = read.number(4 + word, word).unwrap_or_default();
            start..start.saturating_add(length)
        } else {
            inline..inline + length
        };
        entries.push(Entry {
            tag: read.u16(0).unwrap_or_default(),
            raw: raw.to_vec(),
            width,
            count,
            values,
            outside,
        });
    }
    let next = layout.read(&block).number(block.len() - layout.word(), layout.word());
    Ok(Directory { entries, next: next.unwrap_or_default(), range: at..end })
}

/// Thứ gom được khi đi qua các thư mục.
struct Found<'a> {
    edit: &'a mut InPlace,
    /// Thư mục còn phải đọc.
    pending: &'a mut Vec<u64>,
    /// Khối điểm ảnh, và giá trị của thẻ được giữ.
    plain: &'a mut Vec<Range<u64>>,
    /// Khối dữ liệu phải xem bên trong.
    inner: &'a mut Vec<(Range<u64>, Inner)>,
}

impl Found<'_> {
    fn look(&mut self, range: Range<u64>, kind: Inner) -> Step<()> {
        if self.inner.len() >= INNER_MAX {
            return refuse("it is made of too many fragments");
        }
        self.inner.push((range, kind));
        Ok(())
    }
}

/// Viết lại `directory` chỉ còn thẻ được giữ và đánh dấu byte nó cần. Trả: thư mục này có ảnh không.
async fn clean(
    source: &mut Source<'_>,
    layout: Layout,
    directory: &Directory,
    found: &mut Found<'_>,
) -> Step<bool> {
    let size = source.size();
    let find = |tag: u16| directory.entries.iter().find(|entry| entry.tag == tag);
    if find(DNG_VERSION).is_some() {
        return refuse("camera raw images are not supported");
    }
    let mut compression = 1;
    let mut kept = Vec::new();
    for entry in &directory.entries {
        // Giá trị ngoài file hay kiểu lạ: không bộ đọc nào dùng được, bỏ thẻ.
        let sound = entry.width.is_some() && entry.values.end <= size;
        if KEPT.contains(&entry.tag) && sound {
            if entry.outside {
                found.edit.keep(entry.values.clone())?;
                if entry.tag != JPEG_TABLES {
                    InPlace::add(found.plain, entry.values.clone())?;
                }
            }
            kept.push(entry);
        } else if entry.outside && sound {
            found.edit.drop(entry.values.clone())?;
        }
    }
    // Mỗi bộ đọc lấy một giá trị khác nhau: không biết khối ảnh là gì.
    if kept.iter().filter(|entry| entry.tag == COMPRESSION).count() > 1 {
        return refuse("its structure is damaged");
    }
    for entry in &kept {
        match entry.tag {
            COMPRESSION => {
                compression = numbers(source, layout, entry, 1).await?.pop().unwrap_or(1)
            }
            PHOTOMETRIC => {
                // Ma trận màu của cảm biến: ảnh thô.
                let kind = numbers(source, layout, entry, 1).await?.pop();
                if matches!(kind, Some(32803 | 34892)) {
                    return refuse("camera raw images are not supported");
                }
            }
            SUB_DIRECTORIES => {
                let more = numbers(source, layout, entry, DIRECTORIES_MAX as u64).await?;
                // Lấy ra từ cuối: đảo lại để đọc theo thứ tự trong thư mục, thường cũng là thứ tự trong file.
                found.pending.extend(more.into_iter().rev());
                if found.pending.len() > DIRECTORIES_MAX {
                    return refuse(TOO_MANY);
                }
            }
            JPEG_TABLES => found.look(entry.values.clone(), Inner::Tables)?,
            _ => {}
        }
    }
    for tag in [EXIF_DIRECTORY, GPS_DIRECTORY, INTEROP_DIRECTORY] {
        if let Some(entry) = find(tag).filter(|entry| entry.width.is_some() && !entry.outside) {
            for at in numbers(source, layout, entry, 1).await? {
                forget(source, layout, at, found.edit).await?;
            }
        }
    }

    let mut pictured = false;
    for (offsets, lengths) in [(STRIP_OFFSETS, STRIP_BYTES), (TILE_OFFSETS, TILE_BYTES)] {
        let of = |tag: u16| kept.iter().find(|entry| entry.tag == tag);
        let Some(offsets) = of(offsets) else { continue };
        let Some(lengths) = of(lengths) else {
            return refuse("it does not say how long its picture is");
        };
        if offsets.count != lengths.count {
            return refuse("its structure is damaged");
        }
        let starts = numbers(source, layout, offsets, STRIPS_MAX).await?;
        let lengths = numbers(source, layout, lengths, STRIPS_MAX).await?;
        let kind = Inner::of(compression)?;
        for (start, length) in starts.into_iter().zip(lengths) {
            let strip = start.min(size)..start.saturating_add(length).min(size);
            if strip.is_empty() {
                continue;
            }
            pictured = true;
            match kind {
                Some(kind) => found.look(strip.clone(), kind)?,
                None => InPlace::add(found.plain, strip.clone())?,
            }
            found.edit.keep(strip)?;
        }
    }

    let mut block = layout.write(kept.len() as u64, layout.count() as usize);
    for entry in &kept {
        block.extend_from_slice(&entry.raw);
    }
    block.extend(layout.write(directory.next, layout.word()));
    block.resize((directory.range.end - directory.range.start) as usize, 0);
    found.edit.write(directory.range.start, block)?;
    Ok(pictured)
}

/// Bỏ cả thư mục con ở `at` và mọi giá trị nó trỏ tới; đọc không ra thì thôi (không thẻ nào giữ nó).
async fn forget(source: &mut Source<'_>, layout: Layout, at: u64, edit: &mut InPlace) -> Step<()> {
    let mut pending = vec![at];
    // EXIF trỏ tới Interop: hai tầng là đủ, giới hạn để file vòng không lặp mãi.
    for _ in 0..4 {
        let Some(at) = pending.pop() else { break };
        let directory = match directory(source, layout, at).await {
            Ok(directory) => directory,
            Err(Stop::Refused(_)) => continue,
            Err(failed) => return Err(failed),
        };
        edit.drop(directory.range.clone())?;
        for entry in &directory.entries {
            if entry.outside && entry.values.end <= source.size() {
                edit.drop(entry.values.clone())?;
            } else if matches!(entry.tag, GPS_DIRECTORY | INTEROP_DIRECTORY)
                && entry.width.is_some()
            {
                pending.extend(numbers(source, layout, entry, 1).await?);
            }
        }
    }
    Ok(())
}

/// Giá trị số nguyên không dấu của `entry`, tối đa `most` giá trị (nhiều hơn thì từ chối).
async fn numbers(
    source: &mut Source<'_>,
    layout: Layout,
    entry: &Entry,
    most: u64,
) -> Step<Vec<u64>> {
    let width = entry.width.unwrap_or_default() as usize;
    if entry.count > most || !matches!(width, 1 | 2 | 4 | 8) {
        return refuse("its structure is damaged");
    }
    // Không quá `most` giá trị 8 byte, nên vừa bộ nhớ.
    let values = source.bytes(entry.values.clone()).await?;
    let read = layout.read(&values);
    Ok((0..values.len()).step_by(width).filter_map(|at| read.number(at, width)).collect())
}
