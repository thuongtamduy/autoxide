//! BMP và ICO / CUR. BMP không có chỗ cho metadata: chỉ bỏ phần nối sau điểm ảnh. ICO chứa các ảnh BMP hay PNG: ảnh PNG
//! được xoá metadata tại chỗ, byte không ảnh nào dùng thành 0.

use super::bytes::Slice;
use super::plan::{InPlace, Plan};
use super::png;
use super::reader::{Reader, Step, refuse};

pub(crate) async fn bitmap(reader: &mut Reader) -> Step<Plan> {
    let size = reader.size();
    reader.seek(0).await?;
    let head = reader.exact(34).await?;
    let read = Slice::little(&head);
    let mut end = size;
    // Tiêu đề V5 (124 byte) đặt hồ sơ màu ở sau điểm ảnh: phần cần giữ tới hết hồ sơ đó.
    let mut profile = 0;
    if read.u32(14).is_some_and(|header| header >= 124) {
        reader.seek(126).await?;
        let place = reader.exact(8).await?;
        let place = Slice::little(&place);
        let number = |at| u64::from(place.u32(at).unwrap_or_default());
        if number(4) > 0 {
            profile = 14 + number(0) + number(4);
        }
    }
    // Tiêu đề 40 byte trở lên mang cách nén; loại cổ (12 byte) thì để nguyên.
    if read.u32(14).is_some_and(|header| header >= 40) {
        match read.u32(30) {
            // Điểm ảnh không nén: biết chính xác chỗ kết thúc.
            Some(0 | 3 | 6) => {
                let side = |at| read.u32(at).map(|side| u64::from((side as i32).unsigned_abs()));
                let (width, height) = (side(18), side(22));
                let bits = read.u16(28).map(u64::from);
                if let (Some(width), Some(height), Some(bits), Some(start)) =
                    (width, height, bits, read.u32(10))
                {
                    let row = (width * bits).div_ceil(32) * 4;
                    end = row.saturating_mul(height).saturating_add(u64::from(start));
                    end = end.max(profile).min(size);
                }
            }
            // Ảnh JPEG hay PNG nằm trong BMP: chỉ dùng khi in, không trình xem nào mở.
            Some(4 | 5) => return refuse("its compression is not supported"),
            _ => {}
        }
    }
    let mut plan = Plan::default();
    plan.keep(0..end)?;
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
