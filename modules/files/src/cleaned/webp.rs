//! WebP: giữ khối ảnh, khung động, kênh trong suốt, hồ sơ màu; bỏ `EXIF`, `XMP ` và khối lạ; sửa độ dài và cờ ở đầu file.

use super::bytes::Slice;
use super::exif;
use super::plan::Plan;
use super::reader::{Reader, Step, refuse};

/// Cờ của khối `VP8X`.
const HAS_EXIF: u8 = 0x08;
const HAS_XMP: u8 = 0x04;
const EXIF_MAX: u64 = 1024 * 1024;
const CHUNKS_MAX: usize = 100_000;

pub(crate) async fn plan(reader: &mut Reader) -> Step<Plan> {
    reader.seek(0).await?;
    let head = reader.exact(12).await?;
    if !head.starts_with(b"RIFF") || head[8..] != *b"WEBP" {
        return refuse("it is not a WebP image");
    }
    let declared = u64::from(Slice::little(&head).u32(4).unwrap_or_default());
    let end = 8 + declared;
    // Byte đệm cuối có thể thiếu.
    if end > reader.size() + 1 {
        return refuse("it is cut short");
    }
    let end = end.min(reader.size());
    let mut plan = Plan::default();
    // Khối `VP8X` viết lại sau, khi đã biết hướng xoay.
    let mut extended = None;
    let mut orientation = None;
    let mut pictured = false;
    let mut at = 12;
    let mut seen = 0;
    while at < end {
        seen += 1;
        if seen > CHUNKS_MAX {
            return refuse("it is made of too many fragments");
        }
        let (kind, data) = chunk(reader, at, end).await?;
        let next = data.end + (data.end - data.start) % 2;
        match &kind {
            b"VP8X" => {
                if at != 12 || data.end - data.start != 10 {
                    return refuse("its header is damaged");
                }
                extended = Some(reader.exact(10).await?.to_vec());
            }
            b"VP8 " | b"VP8L" | b"ALPH" | b"ICCP" | b"ANIM" | b"ANMF" => {
                if &kind == b"ANMF" {
                    frame(reader, data.start, data.end).await?;
                }
                pictured |= matches!(&kind, b"VP8 " | b"VP8L" | b"ANMF");
                plan.keep(at..next.min(end))?;
                if next > end {
                    plan.insert(vec![0])?;
                }
            }
            b"EXIF" if data.end - data.start <= EXIF_MAX && orientation.is_none() => {
                orientation = exif::orientation(&reader.exact(data.end - data.start).await?);
            }
            _ => {}
        }
        at = next;
    }
    if !pictured {
        return refuse("it holds no picture");
    }
    let mut start = b"RIFF\0\0\0\0WEBP".to_vec();
    if let Some(mut header) = extended {
        header[0] &= !(HAS_EXIF | HAS_XMP);
        if let Some(orientation) = orientation {
            header[0] |= HAS_EXIF;
            let block = exif::minimal(Some(orientation));
            let mut chunk = b"EXIF".to_vec();
            chunk.extend_from_slice(&(block.len() as u32).to_le_bytes());
            chunk.extend_from_slice(&block);
            plan.insert(chunk)?;
        }
        start.extend_from_slice(b"VP8X\x0a\0\0\0");
        start.extend_from_slice(&header);
    }
    let size = plan.size() + start.len() as u64 - 8;
    let Ok(size) = u32::try_from(size) else { return refuse("it is too large") };
    start[4..8].copy_from_slice(&size.to_le_bytes());
    plan.lead(start);
    Ok(plan)
}

/// Metadata của ảnh WebP nằm ở `range` (khối ảnh trong TIFF): dữ liệu của mọi khối không phải ảnh, và mọi thứ sau ảnh.
pub(crate) async fn payloads(
    reader: &mut Reader,
    range: std::ops::Range<u64>,
) -> Step<Vec<std::ops::Range<u64>>> {
    reader.seek(range.start).await?;
    if range.end - range.start < 12 {
        return refuse("it is cut short");
    }
    let head = reader.exact(12).await?;
    if !head.starts_with(b"RIFF") || head[8..] != *b"WEBP" {
        return refuse("it is not a WebP image");
    }
    let end = range.start + 8 + u64::from(Slice::little(&head).u32(4).unwrap_or_default());
    // Byte đệm cuối có thể thiếu.
    if end > range.end + 1 {
        return refuse("it is cut short");
    }
    let end = end.min(range.end);
    let mut payloads = Vec::new();
    let mut pictured = false;
    let mut at = range.start + 12;
    while at < end {
        if payloads.len() >= CHUNKS_MAX {
            return refuse("it is made of too many fragments");
        }
        let (kind, data) = chunk(reader, at, end).await?;
        at = data.end + (data.end - data.start) % 2;
        match &kind {
            b"VP8 " | b"VP8L" => pictured = true,
            b"VP8X" if data.end - data.start == 10 => {}
            b"ALPH" | b"ICCP" => {}
            _ => payloads.push(data.start..at.min(end)),
        }
    }
    payloads.push(end..range.end);
    if pictured { Ok(payloads) } else { refuse("it holds no picture") }
}

/// Tên và khoảng dữ liệu của khối ở `at`; vị trí đọc nằm ở đầu dữ liệu.
async fn chunk(reader: &mut Reader, at: u64, end: u64) -> Step<([u8; 4], std::ops::Range<u64>)> {
    if end - at < 8 {
        return refuse("it is cut short");
    }
    reader.seek(at).await?;
    let head = reader.exact(8).await?;
    let read = Slice::little(&head);
    let length = u64::from(read.u32(4).unwrap_or_default());
    let data = at + 8..at + 8 + length;
    if data.end > end {
        return refuse("it is cut short");
    }
    Ok((read.tag(0).unwrap_or_default(), data))
}

/// Khung động ở `start..end` chỉ chứa khối ảnh.
async fn frame(reader: &mut Reader, start: u64, end: u64) -> Step<()> {
    let mut at = start + 16;
    while at < end {
        let (kind, data) = chunk(reader, at, end).await?;
        if !matches!(&kind, b"VP8 " | b"VP8L" | b"ALPH") {
            return refuse("one of its frames holds more than a picture");
        }
        at = data.end + (data.end - data.start) % 2;
    }
    Ok(())
}
