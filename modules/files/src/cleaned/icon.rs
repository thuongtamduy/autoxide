//! BMP và ICO / CUR. BMP không có chỗ cho metadata: chỉ bỏ phần nối sau điểm ảnh. ICO chứa các ảnh BMP hay PNG: ảnh PNG
//! được xoá metadata tại chỗ, byte không ảnh nào dùng thành 0.

use super::bytes::Slice;
use super::plan::{InPlace, Plan};
use super::png;
use super::reader::{Reader, Step, refuse};

pub(crate) async fn bitmap(reader: &mut Reader) -> Step<Plan> {
    let size = reader.size();
    reader.seek(0).await?;
    let head = reader.exact(size.min(138)).await?;
    let read = Slice::little(&head);
    let (Some(start), Some(header)) = (read.u32(10), read.u32(14)) else {
        return refuse("it is cut short");
    };
    // Loại cổ (12 byte) ghi cạnh bằng 2 byte và không bao giờ nén.
    let (width, height, bits, packing) = if header == 12 {
        (read.u16(18).map(u64::from), read.u16(20).map(u64::from), read.u16(24), Some(0))
    } else {
        let side = |at| read.u32(at).map(|side| u64::from((side as i32).unsigned_abs()));
        (side(18), side(22), read.u16(28), read.u32(30))
    };
    let (Some(width), Some(height), Some(bits), Some(packing)) = (width, height, bits, packing)
    else {
        return refuse("it is cut short");
    };
    let pixels = match packing {
        // Điểm ảnh không nén: biết chính xác chỗ kết thúc.
        0 | 3 | 6 => ((width * u64::from(bits)).div_ceil(32) * 4).saturating_mul(height),
        // Nén theo dãy: cỡ phần điểm ảnh nằm ở đầu file.
        1 | 2 => match read.u32(34) {
            Some(length) if length > 0 => u64::from(length),
            _ => return refuse("it does not say where the picture ends"),
        },
        // Ảnh JPEG hay PNG nằm trong BMP: chỉ dùng khi in, không trình xem nào mở.
        _ => return refuse("its compression is not supported"),
    };
    let mut end = pixels.saturating_add(u64::from(start));
    // Tiêu đề V5 (124 byte) đặt hồ sơ màu nhúng ở sau điểm ảnh: phần cần giữ tới hết hồ sơ đó. Hồ sơ ICC tự ghi độ dài của nó.
    if header >= 124 && read.u32(70) == Some(0x4D42_4544) {
        let place = 14 + u64::from(read.u32(126).unwrap_or_default());
        let length = u64::from(read.u32(130).unwrap_or_default());
        if length >= 128 && place + length <= size {
            reader.seek(place).await?;
            let profile = reader.exact(40).await?;
            let own = Slice::big(&profile);
            if own.u32(0).map(u64::from) == Some(length) && own.tag(36) == Some(*b"acsp") {
                end = end.max(place + length);
            }
        }
    }
    let mut plan = Plan::default();
    plan.keep(0..end.min(size))?;
    Ok(plan)
}

pub(crate) async fn icon(reader: &mut Reader) -> Step<Plan> {
    let size = reader.size();
    reader.seek(0).await?;
    let head = reader.exact(6).await?;
    let count = u64::from(Slice::little(&head).u16(4).unwrap_or_default());
    if count == 0 || count > 1024 {
        return refuse("it holds no picture");
    }
    let table = reader.exact(count * 16).await?;
    let mut edit = InPlace::default();
    edit.keep(0..6 + count * 16)?;
    let mut end = 6 + count * 16;
    let mut seen = std::collections::HashSet::new();
    for entry in table.as_chunks::<16>().0 {
        let read = Slice::little(entry);
        let length = u64::from(read.u32(8).unwrap_or_default());
        let start = u64::from(read.u32(12).unwrap_or_default());
        let range = start..start + length;
        if length < 8 || range.end > size {
            return refuse("it is cut short");
        }
        // Nhiều mục trỏ cùng một ảnh: xoá một lần.
        if !seen.insert((start, length)) {
            continue;
        }
        reader.seek(start).await?;
        if reader.exact(4).await?[..] == *b"\x89PNG" {
            png::blank(reader, range.clone(), &mut edit).await?;
        }
        end = end.max(range.end);
        edit.keep(range)?;
    }
    edit.plan(end)
}
