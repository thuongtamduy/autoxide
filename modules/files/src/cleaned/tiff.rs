//! TIFF và BigTIFF: mọi thứ trỏ bằng vị trí trong file nên bản sạch giữ nguyên vị trí. Chỉ thẻ cần để hiện ảnh được giữ; khối
//! ảnh và giá trị của các thẻ đó được giữ, mọi byte khác (EXIF, GPS, XMP, IPTC, toạ độ bản đồ, chú thích, dữ liệu hãng máy,
//! phần không thẻ nào trỏ tới) thành 0. Ảnh thô của máy ảnh (DNG, CR2, NEF…) bị từ chối: bỏ thẻ riêng thì không mở được nữa.

use std::collections::HashSet;
use std::ops::Range;

use super::bytes::{Endian, Slice};
use super::jpeg;
use super::plan::{InPlace, Plan};
use super::reader::{BLOCK_MAX, Reader, Step, Stop, refuse};

const DIRECTORIES_MAX: usize = 1000;
const ENTRIES_MAX: u64 = 4096;
/// Số khối ảnh (strip / tile) tối đa của một thư mục.
const STRIPS_MAX: u64 = 250_000;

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
const KEPT: [u16; 57] = [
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
    34675,
];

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
    reader.seek(0).await?;
    let head = reader.exact(8).await?;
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
        let more = reader.exact(8).await?;
        edit.keep(0..16)?;
        layout.read(&more).number(0, 8)
    } else {
        edit.keep(0..8)?;
        read.number(4, 4)
    };
    let mut pending = vec![first.unwrap_or_default()];
    let mut seen = HashSet::new();
    let mut pictured = false;
    while let Some(at) = pending.pop() {
        if at == 0 {
            continue;
        }
        // Chuỗi thư mục vòng lại chính nó: mỗi thư mục chỉ đọc một lần.
        if !seen.insert(at) {
            continue;
        }
        if seen.len() > DIRECTORIES_MAX {
            return refuse("it is made of too many fragments");
        }
        let directory = directory(reader, layout, at).await?;
        pending.push(directory.next);
        pictured |= clean(reader, layout, &directory, &mut edit, &mut pending).await?;
    }
    if !pictured {
        return refuse("it holds no picture");
    }
    edit.plan(size)
}

/// Đọc thư mục ở `at`.
async fn directory(reader: &mut Reader, layout: Layout, at: u64) -> Step<Directory> {
    let within = |end: Option<u64>, size: u64| end.filter(|end| *end <= size);
    let size = reader.size();
    if within(at.checked_add(layout.count()), size).is_none() {
        return refuse("it points outside itself");
    }
    reader.seek(at).await?;
    let count = reader.exact(layout.count()).await?;
    let count = layout.read(&count).number(0, count.len()).unwrap_or_default();
    if count > ENTRIES_MAX {
        return refuse("it is made of too many fragments");
    }
    let table = at + layout.count();
    let end = table + count * layout.entry() + layout.word() as u64;
    if end > size {
        return refuse("it points outside itself");
    }
    let block = reader.exact(end - table).await?;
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

/// Viết lại `directory` chỉ còn thẻ được giữ và đánh dấu byte nó cần. Trả: thư mục này có ảnh không.
async fn clean(
    reader: &mut Reader,
    layout: Layout,
    directory: &Directory,
    edit: &mut InPlace,
    pending: &mut Vec<u64>,
) -> Step<bool> {
    let size = reader.size();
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
                edit.keep(entry.values.clone())?;
            }
            kept.push(entry);
        } else if entry.outside && sound {
            edit.drop(entry.values.clone())?;
        }
    }
    for entry in &kept {
        match entry.tag {
            COMPRESSION => {
                compression = numbers(reader, layout, entry, 1).await?.pop().unwrap_or(1)
            }
            PHOTOMETRIC => {
                // Ma trận màu của cảm biến: ảnh thô.
                let kind = numbers(reader, layout, entry, 1).await?.pop();
                if matches!(kind, Some(32803 | 34892)) {
                    return refuse("camera raw images are not supported");
                }
            }
            SUB_DIRECTORIES => {
                pending.extend(numbers(reader, layout, entry, DIRECTORIES_MAX as u64).await?);
                if pending.len() > DIRECTORIES_MAX {
                    return refuse("it is made of too many fragments");
                }
            }
            JPEG_TABLES => {
                for range in jpeg::tables(reader, entry.values.clone()).await?.payloads {
                    edit.drop(range)?;
                }
            }
            _ => {}
        }
    }
    for tag in [EXIF_DIRECTORY, GPS_DIRECTORY, INTEROP_DIRECTORY] {
        if let Some(entry) = find(tag).filter(|entry| entry.width.is_some() && !entry.outside) {
            for at in numbers(reader, layout, entry, 1).await? {
                forget(reader, layout, at, edit).await?;
            }
        }
    }

    let mut pictured = false;
    // Vài phần mềm dùng chung một khối cho nhiều chỗ giống nhau: đọc một lần.
    let mut scanned = HashSet::new();
    for (offsets, lengths) in [(STRIP_OFFSETS, STRIP_BYTES), (TILE_OFFSETS, TILE_BYTES)] {
        let of = |tag: u16| kept.iter().find(|entry| entry.tag == tag);
        let Some(offsets) = of(offsets) else { continue };
        let Some(lengths) = of(lengths) else {
            return refuse("it does not say how long its picture is");
        };
        if offsets.count != lengths.count {
            return refuse("its structure is damaged");
        }
        let starts = numbers(reader, layout, offsets, STRIPS_MAX).await?;
        let lengths = numbers(reader, layout, lengths, STRIPS_MAX).await?;
        for (start, length) in starts.into_iter().zip(lengths) {
            let strip = start.min(size)..start.saturating_add(length).min(size);
            if strip.is_empty() {
                continue;
            }
            pictured = true;
            match compression {
                // Mỗi khối là một ảnh JPEG, có thể mang metadata riêng.
                7 if scanned.insert((strip.start, strip.end)) => {
                    for range in jpeg::scan(reader, strip.clone()).await?.payloads {
                        edit.drop(range)?;
                    }
                }
                6 | 32767 | 34713 | 34892 => {
                    return refuse("its compression is not supported");
                }
                _ => {}
            }
            edit.keep(strip)?;
        }
    }

    let mut block = layout.write(kept.len() as u64, layout.count() as usize);
    for entry in &kept {
        block.extend_from_slice(&entry.raw);
    }
    block.extend(layout.write(directory.next, layout.word()));
    block.resize((directory.range.end - directory.range.start) as usize, 0);
    edit.write(directory.range.start, block)?;
    Ok(pictured)
}

/// Bỏ cả thư mục con ở `at` và mọi giá trị nó trỏ tới; đọc không ra thì thôi (không thẻ nào giữ nó).
async fn forget(reader: &mut Reader, layout: Layout, at: u64, edit: &mut InPlace) -> Step<()> {
    let mut pending = vec![at];
    // EXIF trỏ tới Interop: hai tầng là đủ, giới hạn để file vòng không lặp mãi.
    for _ in 0..4 {
        let Some(at) = pending.pop() else { break };
        let directory = match directory(reader, layout, at).await {
            Ok(directory) => directory,
            Err(Stop::Refused(_)) => continue,
            Err(failed) => return Err(failed),
        };
        edit.drop(directory.range.clone())?;
        for entry in &directory.entries {
            if entry.outside && entry.values.end <= reader.size() {
                edit.drop(entry.values.clone())?;
            } else if matches!(entry.tag, GPS_DIRECTORY | INTEROP_DIRECTORY)
                && entry.width.is_some()
            {
                pending.extend(numbers(reader, layout, entry, 1).await?);
            }
        }
    }
    Ok(())
}

/// Giá trị số nguyên không dấu của `entry`, tối đa `most` giá trị (nhiều hơn thì từ chối).
async fn numbers(reader: &mut Reader, layout: Layout, entry: &Entry, most: u64) -> Step<Vec<u64>> {
    let width = entry.width.unwrap_or_default() as usize;
    if entry.count > most || !matches!(width, 1 | 2 | 4 | 8) {
        return refuse("its structure is damaged");
    }
    if entry.values.end > reader.size() {
        return refuse("it points outside itself");
    }
    reader.seek(entry.values.start).await?;
    let mut numbers = Vec::new();
    let mut left = entry.values.end - entry.values.start;
    while left > 0 {
        let block = reader.exact(left.min(BLOCK_MAX as u64)).await?;
        left -= block.len() as u64;
        let read = layout.read(&block);
        numbers.extend((0..block.len()).step_by(width).filter_map(|at| read.number(at, width)));
    }
    Ok(numbers)
}
