//! JPEG: giữ đúng các đoạn cần để hiện ảnh (bảng, khung, dữ liệu quét, JFIF, hồ sơ màu ICC, dấu Adobe), bỏ mọi đoạn khác
//! (EXIF cả ảnh thu nhỏ trong nó, XMP, IPTC, chú thích, đoạn riêng của hãng máy) và mọi thứ sau dấu kết thúc ảnh (ảnh phụ,
//! đoạn phim, khối của điện thoại). Không giải nén điểm ảnh.

use std::ops::Range;

use super::exif;
use super::plan::Plan;
use super::reader::{Reader, Step, refuse};

/// Một ảnh JPEG đã đọc.
#[derive(Debug, Default)]
pub(crate) struct Scan {
    /// Phần giữ, theo thứ tự.
    keeps: Vec<Range<u64>>,
    /// Phần bỏ mà KHÔNG gồm dấu và độ dài của đoạn: cho bản sạch giữ nguyên vị trí.
    pub(crate) payloads: Vec<Range<u64>>,
    orientation: Option<u8>,
    /// Đã gặp khối EXIF: bộ đọc nào cũng chỉ dùng khối đầu.
    described: bool,
    /// Có dữ liệu quét.
    pictured: bool,
}

/// Số khoảng tối đa của một ảnh.
const RANGES_MAX: usize = 50_000;

impl Scan {
    fn keep(&mut self, range: Range<u64>) -> Step<()> {
        if let Some(last) = self.keeps.last_mut()
            && last.end == range.start
        {
            last.end = range.end;
            return Ok(());
        }
        push(&mut self.keeps, range)
    }
}

fn push(ranges: &mut Vec<Range<u64>>, range: Range<u64>) -> Step<()> {
    if ranges.len() >= RANGES_MAX {
        return refuse("it is made of too many fragments");
    }
    if range.start < range.end {
        ranges.push(range);
    }
    Ok(())
}

/// Bản sạch của một file JPEG.
pub(crate) async fn plan(reader: &mut Reader) -> Step<Plan> {
    let scan = scan(reader, 0..reader.size()).await?;
    let mut plan = Plan::default();
    let mut keeps = scan.keeps.into_iter();
    // Khối EXIF chỉ mang hướng xoay đứng ngay sau phần đầu (dấu mở ảnh, JFIF liền nó).
    if let Some(first) = keeps.next() {
        match scan.orientation {
            None => plan.keep(first)?,
            Some(orientation) => {
                let head = first.start + 2;
                plan.keep(first.start..head)?;
                let block = exif::minimal(Some(orientation));
                let mut segment = vec![0xFF, 0xE1];
                // 2 byte độ dài + `Exif\0\0` + khối.
                let length = (2 + 6 + block.len()) as u16;
                segment.extend_from_slice(&length.to_be_bytes());
                segment.extend_from_slice(b"Exif\0\0");
                segment.extend_from_slice(&block);
                plan.insert(segment)?;
                plan.keep(head..first.end)?;
            }
        }
    }
    for range in keeps {
        plan.keep(range)?;
    }
    Ok(plan)
}

/// Đọc ảnh JPEG nằm ở `range` của nội dung.
pub(crate) async fn scan(reader: &mut Reader, range: Range<u64>) -> Step<Scan> {
    let found = tables(reader, range).await?;
    if found.pictured { Ok(found) } else { refuse("it holds no picture") }
}

/// Như [`scan`], cho cả dãy chỉ có bảng mà không có ảnh (bảng dùng chung của các khối ảnh trong TIFF).
pub(crate) async fn tables(reader: &mut Reader, range: Range<u64>) -> Step<Scan> {
    let mut found = Scan::default();
    reader.seek(range.start).await?;
    if reader.exact(2).await?[..] != [0xFF, 0xD8] {
        return refuse("it is not a JPEG image");
    }
    found.keep(range.start..range.start + 2)?;
    // Đoạn vừa đọc là đầu dữ liệu quét: byte theo sau tới dấu kế là dữ liệu ảnh.
    let mut scanning = false;
    let mut end = range.end;
    while let Some((marker, start)) = marker(reader, range.end, &mut found, scanning).await? {
        scanning = false;
        let after = start + 2;
        match marker {
            // Hết ảnh: mọi thứ phía sau bị bỏ.
            0xD9 => {
                found.keep(start..after)?;
                end = after;
                break;
            }
            // Dấu đứng một mình ngoài dữ liệu quét: không cần.
            0x01 | 0xD0..=0xD7 => continue,
            0xC0..=0xCF | 0xDA..=0xDF | 0xE0..=0xEF | 0xF7 | 0xF8 | 0xFE => {}
            _ => return refuse("it has a part no JPEG reader knows"),
        }
        if range.end.saturating_sub(after) < 2 {
            break;
        }
        let length = reader.exact(2).await?;
        let length = u64::from(u16::from_be_bytes([length[0], length[1]]));
        if length < 2 {
            return refuse("one of its parts has an impossible length");
        }
        let next = after + length;
        if next > range.end {
            // Ảnh bị cụt ngay trong một đoạn: phần dở bị bỏ.
            push(&mut found.payloads, after..range.end)?;
            end = range.end;
            break;
        }
        let kept = match marker {
            0xE0..=0xEF | 0xFE => {
                let payload = reader.exact(length - 2).await?;
                if marker == 0xE1 && payload.starts_with(b"Exif\0") && !found.described {
                    found.described = true;
                    found.orientation = exif::orientation(&payload);
                }
                match marker {
                    0xE0 => jfif(&payload),
                    0xE2 => payload.starts_with(b"ICC_PROFILE\0"),
                    // Dấu Adobe (cách trộn màu) dài đúng 12 byte.
                    0xEE => payload.starts_with(b"Adobe") && payload.len() == 12,
                    _ => false,
                }
            }
            _ => true,
        };
        if kept {
            found.keep(start..next)?;
        } else {
            push(&mut found.payloads, after + 2..next)?;
        }
        reader.seek(next).await?;
        if marker == 0xDA {
            (found.pictured, scanning) = (true, true);
        }
    }
    push(&mut found.payloads, end..range.end)?;
    Ok(found)
}

/// Đoạn JFIF đúng cỡ nó khai: 14 byte và ảnh thu nhỏ, không byte thừa.
fn jfif(payload: &[u8]) -> bool {
    let (Some(width), Some(height)) = (payload.get(12), payload.get(13)) else { return false };
    let thumbnail = 3 * usize::from(*width) * usize::from(*height);
    payload.starts_with(b"JFIF\0") && payload.len() == 14 + thumbnail
}

/// Dấu kế tiếp và vị trí của nó, trước `end`; `None`: hết. Ngay sau đầu dữ liệu quét (`scanning`) thì byte trước dấu là
/// dữ liệu ảnh, được giữ; chỗ khác là rác, bị bỏ.
async fn marker(
    reader: &mut Reader,
    end: u64,
    found: &mut Scan,
    scanning: bool,
) -> Step<Option<(u8, u64)>> {
    let from = reader.position();
    let mut escaped = false;
    loop {
        let start = reader.position();
        if start >= end {
            break;
        }
        let chunk = reader.peek(end - start).await?;
        if chunk.is_empty() {
            break;
        }
        let mut at = 0;
        while at < chunk.len() {
            if !escaped {
                match chunk[at..].iter().position(|&byte| byte == 0xFF) {
                    Some(offset) => at += offset + 1,
                    None => break,
                }
                escaped = true;
                continue;
            }
            let byte = chunk[at];
            at += 1;
            match byte {
                // Byte đệm trước dấu: vẫn đang chờ dấu.
                0xFF => {}
                // `FF 00` là byte dữ liệu; `FF D0`–`FF D7` là mốc bên trong dữ liệu quét.
                0x00 => escaped = false,
                0xD0..=0xD7 if scanning => escaped = false,
                marker => {
                    let place = start + at as u64 - 2;
                    if scanning {
                        found.keep(from..place)?;
                    } else {
                        push(&mut found.payloads, from..place)?;
                    }
                    reader.seek(place + 2).await?;
                    return Ok(Some((marker, place)));
                }
            }
        }
        reader.seek(start + chunk.len() as u64).await?;
    }
    // Ảnh bị cụt giữa dữ liệu quét: phần đã có vẫn hiện được.
    if scanning {
        found.keep(from..end)?;
    }
    Ok(None)
}
