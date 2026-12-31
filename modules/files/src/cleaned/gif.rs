//! GIF: giữ khung ảnh, điều khiển khung, số vòng lặp, hồ sơ màu; bỏ chú thích, XMP, khối ứng dụng khác và mọi thứ sau dấu
//! kết thúc.

use super::plan::Plan;
use super::reader::{Reader, Step, refuse};

pub(crate) async fn plan(reader: &mut Reader) -> Step<Plan> {
    let mut plan = Plan::default();
    reader.seek(0).await?;
    let head = reader.exact(13).await?;
    if !head.starts_with(b"GIF8") {
        return refuse("it is not a GIF image");
    }
    let start = 13 + table(head[10]);
    skip_to(reader, start).await?;
    plan.keep(0..start)?;
    let mut pictured = false;
    loop {
        let at = reader.position();
        match reader.byte().await? {
            // Khung ảnh: mô tả, bảng màu riêng, cỡ mã, dữ liệu.
            Some(0x2C) => {
                let descriptor = reader.exact(9).await?;
                let data = at + 10 + table(descriptor[8]) + 1;
                skip_to(reader, data).await?;
                blocks(reader).await?;
                plan.keep(at..reader.position())?;
                pictured = true;
            }
            Some(0x21) => {
                let label = reader.exact(1).await?[0];
                let kept = match label {
                    0xF9 => true,
                    0xFF => {
                        let length = reader.exact(1).await?[0];
                        let name = reader.exact(u64::from(length)).await?;
                        matches!(&name[..], b"NETSCAPE2.0" | b"ANIMEXTS1.0" | b"ICCRGBG1012")
                    }
                    _ => false,
                };
                blocks(reader).await?;
                if kept {
                    plan.keep(at..reader.position())?;
                }
            }
            // Byte 0 thừa giữa hai khối: vài phần mềm ghi, bộ đọc nào cũng bỏ qua.
            Some(0) => {}
            // Kết thúc, hết file hay byte lạ: phía sau không còn gì của ảnh.
            _ => break,
        }
    }
    if !pictured {
        return refuse("it holds no picture");
    }
    plan.insert(vec![0x3B])?;
    Ok(plan)
}

/// Cỡ bảng màu theo byte cờ `flags`.
fn table(flags: u8) -> u64 {
    if flags & 0x80 == 0 { 0 } else { 3 << ((flags & 7) + 1) }
}

async fn skip_to(reader: &mut Reader, to: u64) -> Step<()> {
    if to > reader.size() {
        return refuse("it is cut short");
    }
    reader.seek(to).await
}

/// Đi qua chuỗi khối con tới khối rỗng.
async fn blocks(reader: &mut Reader) -> Step<()> {
    loop {
        match reader.byte().await? {
            None => return refuse("it is cut short"),
            Some(0) => return Ok(()),
            Some(length) => {
                let next = reader.position() + u64::from(length);
                skip_to(reader, next).await?;
            }
        }
    }
}
