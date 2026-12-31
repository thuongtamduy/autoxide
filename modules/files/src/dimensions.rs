//! Rộng và cao của ảnh, đúng chiều người xem thấy, đọc từ phần đầu của nội dung: không giải mã điểm ảnh, không đọc cả ảnh.
//!
//! - Đọc MỘT lần, lúc file được lưu (hoàn tất tải lên, file module tự lưu), rồi nằm ở dòng file: xem danh sách không đọc nội
//!   dung nào. Ảnh lưu từ trước do job mỗi giờ đọc dần (`backfill.rs`).
//! - JPEG, PNG, GIF, WebP, BMP, TIFF, HEIC / HEIF, AVIF. Loại khác (SVG không có cỡ theo pixel, ảnh thô, JPEG XL), ảnh hỏng: để
//!   trống. Hướng xoay (EXIF; ảnh HEIF: thuộc tính `irot`) đã tính vào, nên số trả ra là khung web phải chừa.
//! - Đầu vào là file của người lạ: mọi lượt đọc trừ vào ngân sách của [`Reader`], số nào cũng kiểm khoảng.

mod backfill;
mod heif;

use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;

use crate::cleaned::bytes::{Endian, Slice};
use crate::cleaned::{Format, Reader, Step, Stop, exif, format, refuse};
use crate::entity::FileRow;
use crate::service::FileService;

/// Công việc tối đa cho một ảnh, tính bằng byte đọc: phần đầu của ảnh thật chỉ tới vài trăm KiB.
const WORK_MAX: u64 = 32 * 1024 * 1024;
/// Khối EXIF lớn nhất được đọc để lấy hướng xoay.
const EXIF_MAX: u64 = 1024 * 1024;
/// Số byte đầu đủ để nhận ra định dạng.
const HEAD: u64 = 64;

/// Thời gian tối đa cho một ảnh: nơi lưu treo thì không giữ lượt tải lên hay job lại vì một con số không bắt buộc.
const READ_MAX: Duration = Duration::from_secs(15);

/// Rộng, cao theo pixel.
pub(crate) type Size = (u32, u32);

impl FileService {
    /// Điền kích thước vào `file` sắp lưu, nội dung đã nằm ở nơi lưu. Nơi lưu lỗi thì để job mỗi giờ đọc lại: file vẫn được lưu.
    pub(crate) async fn measure_new(&self, tenant: &TenantContext, file: &mut FileRow) {
        match self.measured(tenant, file, READ_MAX).await {
            Ok(size) => record(file, size),
            Err(error) => {
                tracing::warn!(file_id = %file.id, error = %error, "cannot read the size of an image yet");
            }
        }
    }

    /// Kích thước của `file` đọc từ nơi lưu, chờ tối đa `limit`; `None`: không có gì để đọc. `Err`: nơi lưu lỗi, thử lại được.
    async fn measured(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
        limit: Duration,
    ) -> Result<Option<Size>, Error> {
        if !is_image(&file.content_type) {
            return Ok(None);
        }
        let size = read(self.reader(tenant, file)?, &file.content_type);
        match tokio::time::timeout(limit, size).await {
            Ok(size) => size,
            Err(_) => Err(Error::internal("the storage did not answer in time")),
        }
    }
}

fn is_image(content_type: &str) -> bool {
    content_type.starts_with("image/")
}

/// Ghi kết quả đọc vào dòng file.
pub(crate) fn record(file: &mut FileRow, size: Option<Size>) {
    file.width = size.map(|(width, _)| i64::from(width));
    file.height = size.map(|(_, height)| i64::from(height));
    file.measured = Some(true);
    file.measure_again_at = None;
}

/// Kích thước của nội dung `reader` loại `content_type`; `None`: không phải ảnh, loại không đọc được, hay ảnh hỏng.
pub(crate) async fn read(reader: Reader, content_type: &str) -> Result<Option<Size>, Error> {
    if !is_image(content_type) {
        return Ok(None);
    }
    match shown(&mut reader.within(WORK_MAX)).await {
        Ok((width, height)) if width > 0 && height > 0 => Ok(Some((width, height))),
        Ok(_) | Err(Stop::Refused(_)) => Ok(None),
        Err(Stop::Failed(error)) => Err(error),
    }
}

async fn shown(reader: &mut Reader) -> Step<Size> {
    let head = reader.exact(reader.size().min(HEAD)).await?;
    reader.put_back(head.clone());
    match format(&head, true) {
        Some(Format::Jpeg) => jpeg(reader).await,
        Some(Format::Png) => png(reader).await,
        Some(Format::Webp) => webp(reader).await,
        Some(Format::Tiff) => tiff(reader).await,
        Some(Format::Heif) => heif::shown(reader).await,
        // Khung chung của cả ảnh động, ngay sau chữ ký.
        Some(Format::Gif) => match (little(&head, 6, 2), little(&head, 8, 2)) {
            (Some(width), Some(height)) => Ok((width, height)),
            _ => refuse("it is cut short"),
        },
        Some(Format::Bitmap) => bitmap(&head),
        _ => refuse("its size is not read"),
    }
}

fn little(bytes: &[u8], at: usize, width: usize) -> Option<u32> {
    Slice::little(bytes).number(at, width).and_then(|value| u32::try_from(value).ok())
}

/// Đổi chỗ rộng và cao khi hướng EXIF xoay ảnh một góc vuông (5 tới 8).
fn turned((width, height): Size, orientation: Option<u8>) -> Size {
    if orientation.is_some_and(|value| value >= 5) { (height, width) } else { (width, height) }
}

/// Đi qua các đoạn tới đoạn mô tả khung (`SOF`), nhớ hướng xoay của khối EXIF đầu tiên gặp trên đường.
async fn jpeg(reader: &mut Reader) -> Step<Size> {
    reader.seek(2).await?;
    let (mut described, mut orientation) = (false, None);
    loop {
        // Rác trước dấu, và byte đệm `FF` giữa dấu.
        while reader.exact(1).await?[0] != 0xFF {}
        let mut marker = 0xFF;
        while marker == 0xFF {
            marker = reader.exact(1).await?[0];
        }
        if matches!(marker, 0x00 | 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if matches!(marker, 0xD9 | 0xDA) {
            return refuse("it has no frame header");
        }
        let length = reader.exact(2).await?;
        let length = u64::from(u16::from_be_bytes([length[0], length[1]]));
        let Some(length) = length.checked_sub(2) else {
            return refuse("one of its parts has an impossible length");
        };
        let next = reader.position() + length;
        match marker {
            // `C4`, `C8`, `CC` là bảng, không phải khung.
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let frame = reader.exact(5).await?;
                let read = |at: usize| u32::from(u16::from_be_bytes([frame[at], frame[at + 1]]));
                return Ok(turned((read(3), read(1)), orientation));
            }
            0xE1 if !described => {
                let block = reader.exact(length).await?;
                if block.starts_with(b"Exif\0") {
                    described = true;
                    orientation = exif::orientation(&block);
                }
            }
            _ => {}
        }
        reader.seek(next).await?;
    }
}

/// Kích thước ở chunk đầu; hướng xoay ở chunk `eXIf` đứng trước dữ liệu ảnh.
async fn png(reader: &mut Reader) -> Step<Size> {
    let head = reader.exact(33).await?;
    let read = Slice::big(&head);
    let (Some(b"IHDR"), Some(width), Some(height)) =
        (read.tag(12).as_ref(), read.u32(16), read.u32(20))
    else {
        return refuse("its structure is damaged");
    };
    Ok(turned((width, height), if_told(png_orientation(reader).await)?))
}

async fn png_orientation(reader: &mut Reader) -> Step<Option<u8>> {
    loop {
        let head = reader.exact(8).await?;
        let read = Slice::big(&head);
        let length = u64::from(read.u32(0).unwrap_or_default());
        match read.tag(4).unwrap_or_default().as_ref() {
            b"IDAT" | b"IEND" => return Ok(None),
            b"eXIf" if length <= EXIF_MAX => {
                return Ok(exif::orientation(&reader.exact(length).await?));
            }
            _ => reader.seek(reader.position() + length + 4).await?,
        }
    }
}

/// Hướng xoay tìm được sau khi đã biết hai cạnh: file cụt hay quá dài thì coi như không xoay; nơi lưu lỗi thì vẫn là lỗi.
fn if_told(orientation: Step<Option<u8>>) -> Step<Option<u8>> {
    match orientation {
        Err(Stop::Refused(_)) => Ok(None),
        other => other,
    }
}

async fn webp(reader: &mut Reader) -> Step<Size> {
    // `RIFF`, cỡ, `WEBP`, rồi đầu khối thứ nhất và 10 byte dữ liệu của nó.
    // Ảnh không mất mát bé nhất ngắn hơn 30 byte; hai kiểu kia cần đủ 30.
    let mut head = reader.exact(reader.size().min(30)).await?.to_vec();
    let real = head.len();
    head.resize(30, 0);
    let read = Slice::little(&head);
    let size = match read.tag(12).unwrap_or_default().as_ref() {
        b"VP8 " if real == 30 && head[23..26] == [0x9D, 0x01, 0x2A] => (
            little(&head, 26, 2).map(|side| side & 0x3FFF),
            little(&head, 28, 2).map(|side| side & 0x3FFF),
        ),
        b"VP8L" if real >= 25 && head[20] == 0x2F => {
            let bits = read.u32(21);
            (bits.map(|bits| (bits & 0x3FFF) + 1), bits.map(|bits| ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" if real == 30 => {
            (little(&head, 24, 3).map(|side| side + 1), little(&head, 27, 3).map(|side| side + 1))
        }
        _ => (None, None),
    };
    let (Some(width), Some(height)) = size else { return refuse("its structure is damaged") };
    // Khối EXIF đứng SAU dữ liệu ảnh, và chỉ có khi cờ ở `VP8X` nói vậy.
    let described = &head[12..16] == b"VP8X" && head[20] & 0x08 != 0;
    let orientation = if described { if_told(webp_orientation(reader).await)? } else { None };
    Ok(turned((width, height), orientation))
}

async fn webp_orientation(reader: &mut Reader) -> Step<Option<u8>> {
    // Sau `RIFF` và khối `VP8X` dài 10 byte.
    let mut at = 30;
    while at + 8 <= reader.size() {
        reader.seek(at).await?;
        let head = reader.exact(8).await?;
        let length = u64::from(Slice::little(&head).u32(4).unwrap_or_default());
        if &head[..4] == b"EXIF" && length <= EXIF_MAX {
            return Ok(exif::orientation(&reader.exact(length).await?));
        }
        at += 8 + length + length % 2;
    }
    Ok(None)
}

fn bitmap(head: &[u8]) -> Step<Size> {
    // Đầu bản cũ dài 12 byte ghi mỗi cạnh bằng 2 byte; bản sau 4 byte có dấu, cao âm là xếp hàng từ trên xuống.
    let size = match little(head, 14, 4) {
        Some(12) => (little(head, 18, 2), little(head, 20, 2)),
        Some(40..) => {
            let side = |at| little(head, at, 4).map(|side| side.cast_signed().unsigned_abs());
            (side(18), side(22))
        }
        _ => (None, None),
    };
    match size {
        (Some(width), Some(height)) => Ok((width, height)),
        _ => refuse("its structure is damaged"),
    }
}

/// Ảnh đầu tiên của file TIFF (bản thường, vị trí 4 byte).
async fn tiff(reader: &mut Reader) -> Step<Size> {
    let head = reader.exact(8).await?;
    let Some(endian) = Endian::of(&head) else { return refuse("it is not a TIFF image") };
    let read = Slice { bytes: &head, endian };
    let (Some(42), Some(directory)) = (read.u16(2), read.u32(4)) else {
        return refuse("its size is not read");
    };
    reader.seek(u64::from(directory)).await?;
    let count = reader.exact(2).await?;
    let count = u64::from(Slice { bytes: &count, endian }.u16(0).unwrap_or_default());
    let entries = reader.exact(count * 12).await?;
    let entries = Slice { bytes: &entries, endian };
    let value = |tag: u16| {
        (0..entries.bytes.len()).step_by(12).find(|at| entries.u16(*at) == Some(tag)).and_then(
            |at| match entries.u16(at + 2)? {
                3 => entries.u16(at + 8).map(u32::from),
                4 => entries.u32(at + 8),
                _ => None,
            },
        )
    };
    let orientation = value(exif::ORIENTATION).and_then(|value| u8::try_from(value).ok());
    match (value(256), value(257)) {
        (Some(width), Some(height)) => {
            Ok(turned((width, height), orientation.filter(|value| *value <= 8)))
        }
        _ => refuse("its structure is damaged"),
    }
}

#[cfg(test)]
pub(crate) mod tests;
