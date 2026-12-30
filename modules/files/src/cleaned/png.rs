//! PNG (cả APNG): giữ các chunk cần để hiện ảnh đúng màu, bỏ mọi chunk khác (`eXIf`, chữ `tEXt` / `zTXt` / `iTXt` kể cả
//! XMP, giờ, chunk riêng) và mọi thứ sau `IEND`.

use std::ops::Range;

use bytes::Bytes;

use super::exif;
use super::plan::{InPlace, Plan};
use super::reader::{Reader, Step, refuse};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Chunk giữ lại. Chunk bắt buộc (chữ đầu viết hoa) mà không có ở đây thì ảnh bị từ chối.
const KEPT: [&[u8; 4]; 19] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"cHRM", b"gAMA", b"iCCP", b"sBIT", b"sRGB",
    b"cICP", b"mDCV", b"cLLI", b"bKGD", b"hIST", b"pHYs", b"acTL", b"fcTL", b"fdAT",
];
/// Khối `eXIf` lớn nhất được đọc để lấy hướng xoay.
const EXIF_MAX: u64 = 1024 * 1024;

enum Part {
    Kept(Range<u64>),
    /// Chunk bị bỏ (cả chunk), và hướng xoay nó mang.
    Dropped(Range<u64>, Option<u8>),
}

/// Bản sạch của một file PNG.
pub(crate) async fn plan(reader: &mut Reader) -> Step<Plan> {
    let size = reader.size();
    let mut plan = Plan::default();
    let mut turned = false;
    plan.keep(0..SIGNATURE.len() as u64)?;
    let mut chunks = Chunks::open(reader, 0..size).await?;
    while let Some(part) = chunks.next(reader).await? {
        match part {
            Part::Kept(range) => plan.keep(range)?,
            Part::Dropped(_, Some(orientation)) if !turned => {
                turned = true;
                plan.insert(chunk(b"eXIf", &exif::minimal(Some(orientation))))?;
            }
            Part::Dropped(..) => {}
        }
    }
    chunks.finish()?;
    Ok(plan)
}

/// Xoá tại chỗ metadata của ảnh PNG nằm ở `range` (icon trong file ICO): mỗi chunk bị bỏ thành một chunk riêng toàn byte 0
/// cùng độ dài.
pub(crate) async fn blank(reader: &mut Reader, range: Range<u64>, edit: &mut InPlace) -> Step<()> {
    let end = range.end;
    let mut last = range.start;
    let mut chunks = Chunks::open(reader, range).await?;
    while let Some(part) = chunks.next(reader).await? {
        match part {
            Part::Kept(range) => last = range.end,
            Part::Dropped(range, _) => {
                // Tên chunk phụ, riêng, chép được: bộ đọc nào cũng bỏ qua.
                let kind = *b"zrOs";
                let data = range.start + 8..range.end - 4;
                let mut crc = Crc::new();
                crc.feed(&kind);
                let mut left = data.end - data.start;
                while left > 0 {
                    let some = left.min(64 * 1024);
                    reader.spend(some).await?;
                    crc.zeros(some);
                    left -= some;
                }
                edit.write(range.start + 4, Bytes::copy_from_slice(&kind))?;
                edit.write(data.end, Bytes::copy_from_slice(&crc.finish()))?;
                edit.drop(data)?;
                last = range.end;
            }
        }
    }
    chunks.finish()?;
    edit.drop(last..end)
}

struct Chunks {
    at: u64,
    end: u64,
    pictured: bool,
    ended: bool,
}

impl Chunks {
    async fn open(reader: &mut Reader, range: Range<u64>) -> Step<Self> {
        reader.seek(range.start).await?;
        if reader.exact(SIGNATURE.len() as u64).await?[..] != *SIGNATURE {
            return refuse("it is not a PNG image");
        }
        let at = range.start + SIGNATURE.len() as u64;
        Ok(Chunks { at, end: range.end, pictured: false, ended: false })
    }

    async fn next(&mut self, reader: &mut Reader) -> Step<Option<Part>> {
        if self.ended || self.at >= self.end {
            return Ok(None);
        }
        let start = self.at;
        if self.end - start < 12 {
            return refuse("it is cut short");
        }
        reader.seek(start).await?;
        let head = reader.exact(8).await?;
        let length = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let kind = [head[4], head[5], head[6], head[7]];
        let next = start + 12 + length;
        if next > self.end {
            return refuse("it is cut short");
        }
        self.at = next;
        self.ended = &kind == b"IEND";
        self.pictured |= &kind == b"IDAT";
        if !KEPT.contains(&&kind) {
            if !kind[0].is_ascii_lowercase() {
                return refuse("it has a part no PNG reader knows");
            }
            let orientation = match &kind {
                b"eXIf" if length <= EXIF_MAX => exif::orientation(&reader.exact(length).await?),
                _ => None,
            };
            return Ok(Some(Part::Dropped(start..next, orientation)));
        }
        // Mã kiểm đúng nghĩa là đoạn này đúng là chunk nó khai: độ dài sai không kéo được chunk khác vào phần giữ.
        let mut crc = Crc::new();
        crc.feed(&kind);
        let mut left = length;
        while left > 0 {
            let data = reader.next(left).await?;
            if data.is_empty() {
                return refuse("it is cut short");
            }
            crc.feed(&data);
            left -= data.len() as u64;
        }
        if reader.exact(4).await?[..] != crc.finish() {
            // Chunk phụ hỏng (màu, độ phân giải): bộ đọc nào cũng bỏ qua nó mà vẫn hiện ảnh.
            if kind[0].is_ascii_lowercase() && &kind != b"fdAT" && &kind != b"fcTL" {
                return Ok(Some(Part::Dropped(start..next, None)));
            }
            return refuse("one of its parts is damaged");
        }
        Ok(Some(Part::Kept(start..next)))
    }

    fn finish(&self) -> Step<()> {
        if self.pictured { Ok(()) } else { refuse("it holds no picture") }
    }
}

/// Một chunk hoàn chỉnh.
pub(super) fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut crc = Crc::new();
    crc.feed(kind);
    crc.feed(data);
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(kind);
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(&crc.finish());
    chunk
}

/// CRC-32 của PNG (ISO 3309).
struct Crc(u32);

const TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 { 0xEDB8_8320 ^ (value >> 1) } else { value >> 1 };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

impl Crc {
    fn new() -> Self {
        Crc(u32::MAX)
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.0 = bytes
            .iter()
            .fold(self.0, |crc, byte| TABLE[usize::from((crc as u8) ^ byte)] ^ (crc >> 8));
    }

    fn zeros(&mut self, count: u64) {
        for _ in 0..count {
            self.0 = TABLE[usize::from(self.0 as u8)] ^ (self.0 >> 8);
        }
    }

    fn finish(&self) -> [u8; 4] {
        (!self.0).to_be_bytes()
    }
}
