//! Định dạng xếp bằng "hộp" (ISO BMFF): HEIC / HEIF / AVIF, và JPEG XL, JPEG 2000 dùng cùng cách xếp.
//!
//! HEIC / AVIF trỏ tới ảnh bằng vị trí trong file nên bản sạch giữ nguyên vị trí: khối EXIF, XMP và mọi mục không phải ảnh
//! thành 0 (khối EXIF thành một khối rỗng hợp lệ), phần của `mdat` không ảnh nào dùng cũng vậy, hộp lạ thành hộp trống
//! `free`, hộp lạ ở cuối (đoạn phim của "ảnh động" điện thoại) bị cắt. Hướng xoay và màu nằm ở thuộc tính của ảnh, không ở
//! EXIF, nên giữ được. JPEG XL và JPEG 2000 không trỏ bằng vị trí: hộp thừa bị cắt.

use std::collections::HashMap;
use std::ops::Range;

use bytes::Bytes;

use super::bytes::Slice;
use super::exif;
use super::jpeg;
use super::plan::{InPlace, Plan};
use super::reader::{Reader, Step, refuse};

const BOXES_MAX: usize = 10_000;
/// Độ sâu tối đa của hộp lồng nhau trong `moov`.
const DEPTH_MAX: usize = 8;

/// Loại mục là ảnh, hay ghép từ ảnh khác.
const PICTURES: [&[u8; 4]; 12] = [
    b"hvc1", b"hev1", b"lhv1", b"av01", b"avc1", b"vvc1", b"j2k1", b"jpeg", b"grid", b"iovl",
    b"iden", b"tmap",
];
/// Hộp con của `meta` cần để tìm và dựng ảnh.
const META_KEPT: [&[u8; 4]; 9] =
    [b"hdlr", b"pitm", b"iloc", b"iinf", b"iref", b"iprp", b"idat", b"dinf", b"grpl"];

/// Hộp con của đầu ảnh JPEG 2000 cần để dựng ảnh.
const JP2_HEADER: [&[u8; 4]; 7] = [b"ihdr", b"bpcc", b"colr", b"pclr", b"cmap", b"cdef", b"res "];

/// Một hộp: loại, đầu hộp, dữ liệu.
struct Boxed {
    kind: [u8; 4],
    start: u64,
    data: Range<u64>,
}

/// Các hộp cùng tầng của cả nội dung.
async fn top(reader: &mut Reader) -> Step<Vec<Boxed>> {
    let size = reader.size();
    let mut found = Vec::new();
    let mut at = 0;
    while at < size {
        if found.len() >= BOXES_MAX {
            return refuse("it is made of too many fragments");
        }
        reader.seek(at).await?;
        if size - at < 8 {
            // Vài byte thừa ở cuối không thành hộp.
            break;
        }
        let head = reader.exact(8.min(size - at)).await?;
        let read = Slice::big(&head);
        let (mut length, mut header) = (u64::from(read.u32(0).unwrap_or_default()), 8);
        if length == 1 {
            let long = reader.exact(8).await?;
            length = Slice::big(&long).number(0, 8).unwrap_or_default();
            header = 16;
        }
        let end = match length {
            0 => size,
            _ => match at.checked_add(length).filter(|end| *end <= size && length >= header) {
                Some(end) => end,
                None => return refuse("it is cut short"),
            },
        };
        found.push(Boxed {
            kind: read.tag(4).unwrap_or_default(),
            start: at,
            data: at + header..end,
        });
        at = end;
    }
    Ok(found)
}

/// Các hộp trong `bytes` (đã ở bộ nhớ, bắt đầu ở vị trí `base` của file).
fn inside(bytes: &[u8], base: u64) -> Step<Vec<(Boxed, Range<usize>)>> {
    let read = Slice::big(bytes);
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if found.len() >= BOXES_MAX {
            return refuse("it is made of too many fragments");
        }
        let (Some(length), Some(kind)) = (read.u32(at), read.tag(at + 4)) else {
            return refuse("its structure is damaged");
        };
        let (length, header) = match length {
            0 => ((bytes.len() - at) as u64, 8),
            1 => (read.number(at + 8, 8).unwrap_or_default(), 16),
            length => (u64::from(length), 8),
        };
        let left = (bytes.len() - at) as u64;
        if length < header as u64 || length > left {
            return refuse("its structure is damaged");
        }
        let end = at + length as usize;
        let data = at + header..end;
        let place = base + data.start as u64..base + data.end as u64;
        found.push((Boxed { kind, start: base + at as u64, data: place }, data));
        at = end;
    }
    Ok(found)
}

/// Hộp thành hộp trống cùng độ dài.
fn empty(edit: &mut InPlace, found: &Boxed) -> Step<()> {
    edit.write(found.start + 4, Bytes::from_static(b"free"))?;
    edit.drop(found.data.clone())
}

/// JPEG XL: giữ phần ảnh; EXIF, XMP, bản nén của chúng và dữ liệu dựng lại JPEG gốc bị cắt.
pub(crate) async fn jxl(reader: &mut Reader) -> Step<Plan> {
    let kept = [b"JXL ", b"ftyp", b"jxll", b"jxli", b"jxlc", b"jxlp"];
    cut(reader, &kept, &[b"jxlc", b"jxlp"]).await
}

/// JPEG 2000: như trên, và chú thích trong phần đầu của dòng mã thành byte 0.
pub(crate) async fn jp2(reader: &mut Reader) -> Step<Plan> {
    let mut plan = Plan::default();
    let mut pictured = false;
    for found in top(reader).await? {
        match &found.kind {
            b"jP  " | b"ftyp" | b"rreq" => plan.keep(found.start..found.data.end)?,
            b"jp2h" => {
                reader.seek(found.data.start).await?;
                let bytes = reader.exact(found.data.end - found.data.start).await?;
                plan.keep(found.start..found.data.start)?;
                for (part, _) in inside(&bytes, found.data.start)? {
                    if JP2_HEADER.contains(&&part.kind) {
                        plan.keep(part.start..part.data.end)?;
                    } else {
                        // Giữ độ dài để hộp ngoài vẫn đúng.
                        plan.keep(part.start..part.start + 4)?;
                        plan.insert(Bytes::from_static(b"free"))?;
                        plan.keep(part.start + 8..part.data.start)?;
                        plan.zeros(part.data.end - part.data.start)?;
                    }
                }
            }
            b"jp2c" => {
                plan.keep(found.start..found.data.start)?;
                codestream(reader, found.data, &mut plan).await?;
                pictured = true;
            }
            _ => {}
        }
    }
    if pictured { Ok(plan) } else { refuse("it holds no picture") }
}

/// Dòng mã JPEG 2000 không nằm trong hộp.
pub(crate) async fn bare_jp2(reader: &mut Reader) -> Step<Plan> {
    let mut plan = Plan::default();
    codestream(reader, 0..reader.size(), &mut plan).await?;
    Ok(plan)
}

/// Dòng mã JPEG 2000: đoạn đầu chung, rồi từng khối ảnh có đoạn đầu riêng. Chú thích trong các đoạn đầu và mọi thứ sau dấu kết
/// thúc (`FF D9`) thành byte 0.
async fn codestream(reader: &mut Reader, range: Range<u64>, plan: &mut Plan) -> Step<()> {
    reader.seek(range.start).await?;
    if reader.exact(2).await?[..] != [0xFF, 0x4F] {
        return refuse("its structure is damaged");
    }
    let mut from = range.start;
    let mut at = range.start + 2;
    // Chỗ hết của khối ảnh đang đọc.
    let mut block = None;
    loop {
        reader.seek(at).await?;
        let mark = reader.exact(2).await?;
        match mark[..] {
            // Hết đoạn đầu của khối: tới khối sau.
            [0xFF, 0x93] => {
                let Some(end) = block.take() else { return refuse("its structure is damaged") };
                // Khối cuối không ghi độ dài: tìm dấu kết thúc, vì hai byte đó không bao giờ có trong dữ liệu ảnh.
                at = match end {
                    Some(end) => end,
                    None => finish(reader, range.end).await?,
                };
                if at == range.end {
                    break;
                }
                continue;
            }
            [0xFF, 0xD9] => {
                let Some(rest) = range.end.checked_sub(at + 2) else {
                    return refuse("its structure is damaged");
                };
                plan.keep(from..at + 2)?;
                return plan.zeros(rest);
            }
            _ => {}
        }
        let length = reader.exact(2).await?;
        let end = at + 2 + u64::from(u16::from_be_bytes([length[0], length[1]]));
        if mark[0] != 0xFF || end < at + 4 || end > range.end {
            return refuse("its structure is damaged");
        }
        if mark[1] == 0x90 {
            let head = reader.exact(6).await?;
            let length = u64::from(Slice::big(&head).u32(2).unwrap_or_default());
            // 0: khối cuối, kéo tới hết dòng mã.
            let until = (length > 0).then_some(at + length);
            if until.is_some_and(|until| until < end || until > range.end) {
                return refuse("its structure is damaged");
            }
            block = Some(until);
        }
        // Chú thích: giữ dấu, độ dài và kiểu.
        if mark[1] == 0x64 && end >= at + 6 {
            plan.keep(from..at + 6)?;
            plan.zeros(end - at - 6)?;
            from = end;
        }
        at = end;
    }
    plan.keep(from..range.end)
}

/// Chỗ của dấu `FF D9` đầu tiên từ vị trí đang đọc; không có thì `end`.
async fn finish(reader: &mut Reader, end: u64) -> Step<u64> {
    let mut before = 0;
    while reader.position() < end {
        let from = reader.position();
        let bytes = reader.next(end - from).await?;
        if bytes.is_empty() {
            break;
        }
        if before == 0xFF && bytes[0] == 0xD9 {
            return Ok(from - 1);
        }
        if let Some(at) = bytes.windows(2).position(|pair| pair == [0xFF, 0xD9]) {
            return Ok(from + at as u64);
        }
        before = bytes.last().copied().unwrap_or_default();
    }
    Ok(end)
}

/// Giữ hộp loại `kept`, cắt hộp khác; phải có một hộp loại `picture`.
async fn cut(reader: &mut Reader, kept: &[&[u8; 4]], picture: &[&[u8; 4]]) -> Step<Plan> {
    let mut plan = Plan::default();
    let mut pictured = false;
    for found in top(reader).await? {
        if kept.contains(&&found.kind) {
            plan.keep(found.start..found.data.end)?;
            pictured |= picture.contains(&&found.kind);
        }
    }
    if pictured { Ok(plan) } else { refuse("it holds no picture") }
}

/// HEIC, HEIF, AVIF.
pub(crate) async fn heif(reader: &mut Reader) -> Step<Plan> {
    let boxes = top(reader).await?;
    let mut edit = InPlace::default();
    let mut end = 0;
    let mut meta = None;
    let mut strange = Vec::new();
    let moving = boxes.iter().any(|found| &found.kind == b"moov");
    for found in &boxes {
        match &found.kind {
            b"ftyp" => edit.keep(found.start..found.data.end)?,
            b"meta" if meta.is_none() => {
                edit.keep(found.start..found.data.end)?;
                meta = Some(found);
            }
            b"meta" => return refuse("its structure is damaged"),
            b"moov" => {
                edit.keep(found.start..found.data.end)?;
                reader.seek(found.data.start).await?;
                let bytes = reader.exact(found.data.end - found.data.start).await?;
                movie(&bytes, found.data.start, &mut edit)?;
            }
            // Ảnh động: khung nằm rải trong `mdat`, chỉ xoá những chỗ biết là metadata. Ảnh tĩnh: chỉ giữ chỗ ảnh dùng.
            b"mdat" if moving => edit.keep(found.start..found.data.end)?,
            b"mdat" => edit.keep(found.start..found.data.start)?,
            _ => {
                strange.push(found);
                continue;
            }
        }
        end = found.data.end;
    }
    // Hộp lạ nằm giữa thì để lại chỗ trống; nằm sau mọi hộp cần giữ thì bị cắt.
    for found in strange.into_iter().filter(|found| found.start < end) {
        edit.keep(found.start..found.data.start)?;
        empty(&mut edit, found)?;
    }
    match meta {
        Some(meta) => items(reader, meta, &mut edit).await?,
        None if moving => {}
        None => return refuse("it holds no picture"),
    }
    edit.plan(end)
}

/// Vị trí của một mục.
#[derive(Default)]
struct Item {
    kind: [u8; 4],
    extents: Vec<Range<u64>>,
}

/// Đọc hộp `meta`: giữ byte của mục là ảnh, xoá mục khác.
async fn items(reader: &mut Reader, meta: &Boxed, edit: &mut InPlace) -> Step<()> {
    reader.seek(meta.data.start).await?;
    let bytes = reader.exact(meta.data.end - meta.data.start).await?;
    // 4 byte phiên bản và cờ rồi tới các hộp con.
    let Some(children) = bytes.get(4..) else { return refuse("its structure is damaged") };
    let base = meta.data.start + 4;
    let mut found: HashMap<u64, Item> = HashMap::new();
    let mut store = None;
    let mut places = None;
    for (child, at) in inside(children, base)? {
        if !META_KEPT.contains(&&child.kind) {
            empty(edit, &child)?;
            continue;
        }
        let data = &children[at.clone()];
        match &child.kind {
            b"iinf" => kinds(data, &mut found)?,
            b"iloc" => places = Some(at),
            b"idat" => store = Some(child.data.clone()),
            b"iprp" => properties(data, child.data.start, edit)?,
            _ => {}
        }
    }
    let Some(places) = places else { return refuse("it holds no picture") };
    if locations(&children[places], store, reader.size(), &mut found).is_none() {
        return refuse("its structure is damaged");
    }
    let mut pictured = false;
    for item in found.values() {
        if &item.kind == b"jpeg" {
            let [range] = &item.extents[..] else {
                return refuse("its structure is not supported");
            };
            for payload in jpeg::scan(reader, range.clone()).await?.payloads {
                edit.drop(payload)?;
            }
        }
        if PICTURES.contains(&&item.kind) {
            pictured |= !item.extents.is_empty();
            for extent in &item.extents {
                edit.keep(extent.clone())?;
            }
            continue;
        }
        for (index, extent) in item.extents.iter().enumerate() {
            edit.drop(extent.clone())?;
            // Vài bộ đọc từ chối cả ảnh khi khối EXIF không đọc được: để lại một khối hợp lệ không có mục nào.
            let mut block = vec![0; 4];
            block.extend_from_slice(&exif::minimal(None));
            let room = extent.end - extent.start >= block.len() as u64;
            if &item.kind == b"Exif" && index == 0 && room {
                edit.write(extent.start, block)?;
            }
        }
    }
    if pictured { Ok(()) } else { refuse("it holds no picture") }
}

/// Loại của từng mục (hộp `iinf`).
fn kinds(data: &[u8], found: &mut HashMap<u64, Item>) -> Step<()> {
    let version = data.first().copied().unwrap_or_default();
    let skip = if version == 0 { 6 } else { 8 };
    let Some(entries) = data.get(skip..) else { return refuse("its structure is damaged") };
    for (entry, at) in inside(entries, 0)? {
        if &entry.kind != b"infe" {
            continue;
        }
        let entry = &entries[at];
        let read = Slice::big(entry);
        let (id, kind) = match entry.first() {
            Some(2) => (read.number(4, 2), read.tag(8)),
            Some(3) => (read.number(4, 4), read.tag(10)),
            // Bản cũ không nêu loại: chỉ có kiểu MIME, tức là không phải ảnh.
            _ => (read.number(4, 2), Some([0; 4])),
        };
        let (Some(id), Some(kind)) = (id, kind) else {
            return refuse("its structure is damaged");
        };
        found.entry(id).or_default().kind = kind;
    }
    Ok(())
}

/// Chỗ của từng mục (hộp `iloc`); `None`: hộp hỏng hay trỏ ra ngoài.
fn locations(
    data: &[u8],
    store: Option<Range<u64>>,
    size: u64,
    found: &mut HashMap<u64, Item>,
) -> Option<()> {
    let read = Slice::big(data);
    let version = *data.first()?;
    let widths = read.u16(4)?;
    let nibble = |shift: u16| usize::from((widths >> shift) & 0xF);
    let (offsets, lengths, bases) = (nibble(12), nibble(8), nibble(4));
    let indexes = if version == 0 { 0 } else { nibble(0) };
    if [offsets, lengths, bases, indexes].iter().any(|width| !matches!(width, 0 | 4 | 8)) {
        return None;
    }
    let mut at = 6;
    let mut take = |width: usize| {
        let value = read.number(at, width);
        at += width;
        value
    };
    let wide = if version < 2 { 2 } else { 4 };
    let count = take(wide)?;
    let mut total = 0;
    for _ in 0..count {
        let id = take(wide)?;
        let method = if version == 0 { 0 } else { take(2)? & 0xF };
        // Dữ liệu ở file khác, hay nằm trong một mục khác: không hỗ trợ.
        let (elsewhere, base) = (take(2)?, take(bases)?);
        let origin = match method {
            0 => 0..size,
            1 => store.clone()?,
            _ => return None,
        };
        if elsewhere != 0 {
            return None;
        }
        let item = found.entry(id).or_default();
        for _ in 0..take(2)? {
            total += 1;
            if total > BOXES_MAX * 10 {
                return None;
            }
            take(indexes)?;
            let offset = take(offsets)?;
            let length = take(lengths)?;
            let start = origin.start.checked_add(base)?.checked_add(offset)?;
            let end = if length == 0 { origin.end } else { start.checked_add(length)? };
            if start > end || end > origin.end {
                return None;
            }
            item.extents.push(start..end);
        }
    }
    Some(())
}

/// Thuộc tính của ảnh: phần mô tả bằng chữ và phần riêng bị xoá, còn lại (kích thước, xoay, màu) giữ nguyên. Thứ tự của
/// thuộc tính là số hiệu của nó nên không đổi loại hộp.
fn properties(data: &[u8], base: u64, edit: &mut InPlace) -> Step<()> {
    for (container, at) in inside(data, base)? {
        if &container.kind != b"ipco" {
            continue;
        }
        for (property, _) in inside(&data[at], container.data.start)? {
            if matches!(&property.kind, b"udes" | b"uuid" | b"free" | b"skip") {
                edit.drop(property.data)?;
            }
        }
    }
    Ok(())
}

/// Phần `moov` của ảnh động: chỉ nhận track hình; hộp mô tả (`udta`, `meta`, `uuid`) thành hộp trống.
fn movie(bytes: &[u8], base: u64, edit: &mut InPlace) -> Step<()> {
    let mut pending = vec![(0..bytes.len(), base, 0)];
    while let Some((range, base, depth)) = pending.pop() {
        for (found, at) in inside(&bytes[range.clone()], base)? {
            let at = range.start + at.start..range.start + at.end;
            match &found.kind {
                b"udta" | b"meta" | b"uuid" | b"free" | b"skip" => empty(edit, &found)?,
                b"trak" | b"mdia" | b"minf" if depth < DEPTH_MAX => {
                    pending.push((at, found.data.start, depth + 1));
                }
                b"hdlr" if depth == 2 => {
                    let handler = Slice::big(&bytes[at]).tag(8);
                    if !matches!(&handler, Some(kind) if matches!(kind, b"pict" | b"vide" | b"auxv"))
                    {
                        return refuse("it holds more than pictures");
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
