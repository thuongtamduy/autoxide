//! Kích thước của HEIC / HEIF / AVIF: nằm ở thuộc tính của mục chính trong hộp `meta`, không ở dữ liệu ảnh.

use super::Size;
use crate::cleaned::boxes::{inside, top};
use crate::cleaned::bytes::Slice;
use crate::cleaned::{Reader, Step, refuse};

pub(super) async fn shown(reader: &mut Reader) -> Step<Size> {
    let boxes = top(reader).await?;
    let Some(meta) = boxes.iter().find(|found| &found.kind == b"meta") else {
        return refuse("it has no picture of its own");
    };
    reader.seek(meta.data.start).await?;
    let bytes = reader.exact(meta.data.end - meta.data.start).await?;
    let Some(children) = bytes.get(4..) else { return refuse("its structure is damaged") };
    let (mut primary, mut properties, mut links) = (None, Vec::new(), None);
    for (child, at) in inside(children, 0)? {
        let data = &children[at];
        match &child.kind {
            b"pitm" => {
                let width = if data.first() == Some(&0) { 2 } else { 4 };
                primary = Slice::big(data).number(4, width);
            }
            b"iprp" => {
                for (part, at) in inside(data, 0)? {
                    match &part.kind {
                        b"ipco" => {
                            let list = &data[at];
                            let found = inside(list, 0)?;
                            properties = found
                                .into_iter()
                                .map(|(property, at)| (property.kind, &list[at]))
                                .collect();
                        }
                        b"ipma" => links = Some(&data[at]),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let own = primary.zip(links).and_then(|(primary, links)| properties_of(links, primary));
    let Some(own) = own else { return refuse("its structure is damaged") };
    let mut size = None;
    // Theo đúng thứ tự khai: bộ đọc cắt, xoay ảnh theo thứ tự đó.
    for index in own {
        // Số hiệu tính từ 1; 0 là không có.
        let Some((kind, data)) = index.checked_sub(1).and_then(|at| properties.get(at)) else {
            continue;
        };
        let read = Slice::big(data);
        size = match kind {
            b"ispe" => read.u32(4).zip(read.u32(8)),
            // Phần được cắt ra, mỗi cạnh là một phân số.
            b"clap" => {
                let side = |at| read.u32(at)?.checked_div(read.u32(at + 4)?);
                size.and(side(0).zip(side(8)))
            }
            b"irot" if data.first().is_some_and(|angle| angle % 2 == 1) => {
                size.map(|(width, height)| (height, width))
            }
            _ => size,
        };
    }
    size.map_or_else(|| refuse("it does not say its size"), Ok)
}

/// Số hiệu các thuộc tính của mục `item`, theo thứ tự (hộp `ipma`); `None`: không có, hay hộp hỏng.
fn properties_of(data: &[u8], item: u64) -> Option<Vec<usize>> {
    let read = Slice::big(data);
    let flags = read.u32(0)?;
    let (wide_id, wide) = (if flags >> 24 == 0 { 2 } else { 4 }, flags & 1 == 1);
    let count = read.u32(4)?;
    let mut at = 8;
    for _ in 0..count {
        let id = read.number(at, wide_id)?;
        let links = usize::from(*data.get(at + wide_id)?);
        at += wide_id + 1;
        let width = if wide { 2 } else { 1 };
        if id == item {
            // Bit đầu nói thuộc tính có bắt buộc hiểu hay không.
            let mask = if wide { 0x7FFF } else { 0x7F };
            let numbers = (0..links).map(|index| read.number(at + index * width, width));
            return numbers.map(|number| usize::try_from(number? & mask).ok()).collect();
        }
        at += links * width;
    }
    None
}
