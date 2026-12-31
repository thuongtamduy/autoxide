//! Định dạng xếp bằng "hộp" (ISO BMFF): HEIC / HEIF / AVIF, và JPEG XL, JPEG 2000 dùng cùng cách xếp.
//!
//! HEIC / AVIF trỏ tới ảnh bằng vị trí trong file nên bản sạch giữ nguyên vị trí: khối EXIF, XMP và mọi mục không phải ảnh
//! thành 0 (khối EXIF thành một khối rỗng hợp lệ), phần của `mdat` không ảnh nào dùng cũng vậy, hộp lạ thành hộp trống
//! `free`, hộp lạ ở cuối (đoạn phim của "ảnh động" điện thoại) bị cắt. Hướng xoay và màu nằm ở thuộc tính của ảnh, không ở
//! EXIF, nên giữ được. Trong hộp được giữ, chữ tự do (tên mục, tên bộ xử lý, địa chỉ dữ liệu) cũng thành 0, và danh sách quan hệ chỉ
//! được mang số của mục có thật. Metadata khai trùm lên chính cấu trúc của file thì từ chối: xoá nó là file không mở được. JPEG XL và JPEG 2000 không trỏ bằng vị trí: hộp thừa bị cắt.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use bytes::Bytes;

use super::bytes::Slice;
use super::exif;
use super::film::movie;
use super::jpeg;
use super::plan::{InPlace, Plan, crossed, merged};
use super::reader::{Reader, Step, refuse};

const BOXES_MAX: usize = 10_000;
/// Số chỗ phải xoá tối đa của một dòng mã JPEG 2000.
const COMMENTS_MAX: usize = 50_000;

/// Loại mục là ảnh (nén, không nén, một khối của ảnh), hay ghép từ ảnh khác.
const PICTURES: [&[u8; 4]; 15] = [
    b"hvc1", b"hev1", b"lhv1", b"hvt1", b"av01", b"avc1", b"vvc1", b"j2k1", b"jpeg", b"unci",
    b"grid", b"iovl", b"iden", b"tmap", b"sato",
];
/// Loại mục chỉ mô tả ảnh: EXIF, XMP và thứ khác khai bằng kiểu MIME, địa chỉ, vùng được đánh dấu, thông số HDR động. Loại không
/// có ở cả hai danh sách có thể là hình: xoá nó thì ảnh mất hình, giữ nó thì có thể còn nơi chụp, nên ảnh bị từ chối.
const DESCRIPTIONS: [&[u8; 4]; 5] = [b"Exif", b"mime", b"uri ", b"rgan", b"it35"];
/// Hộp con của `meta` cần để tìm và dựng ảnh.
const META_KEPT: [&[u8; 4]; 9] =
    [b"hdlr", b"pitm", b"iloc", b"iinf", b"iref", b"iprp", b"idat", b"dinf", b"grpl"];

/// Thuộc tính cần để hiện ảnh: kích thước, xoay, cắt, màu, độ sáng HDR, cấu hình của bộ giải nén, lớp, vai của ảnh phụ, ống kính
/// của ảnh nổi.
const PROPERTIES: [&[u8; 4]; 38] = [
    b"ispe", b"pixi", b"pasp", b"irot", b"imir", b"clap", b"iscl", b"rloc", b"colr", b"clli",
    b"mdcv", b"cclv", b"amve", b"ndwt", b"reve", b"hvcC", b"lhvC", b"av1C", b"avcC", b"vvcC",
    b"evcC", b"j2kH", b"jpgC", b"uncC", b"cmpd", b"cmpC", b"icef", b"cpat", b"splz", b"a1op",
    b"a1lx", b"lsel", b"tols", b"oinf", b"auxC", b"cmin", b"cmex", b"rref",
];

/// Nhóm mục đổi cách hiện: bản thay thế của nhau (HDR), cặp ảnh nổi, ảnh nhiều cỡ, ảnh tương đương, ảnh chụp liên tiếp.
const GROUPS: [&[u8; 4]; 5] = [b"altr", b"ster", b"pymd", b"eqiv", b"brst"];

/// Hộp con của đầu ảnh JPEG 2000 cần để dựng ảnh.
const JP2_HEADER: [&[u8; 4]; 7] = [b"ihdr", b"bpcc", b"colr", b"pclr", b"cmap", b"cdef", b"res "];

/// Một hộp: loại, đầu hộp, dữ liệu.
pub(crate) struct Boxed {
    pub(crate) kind: [u8; 4],
    pub(super) start: u64,
    pub(crate) data: Range<u64>,
    /// Không ghi độ dài: kéo tới hết phần chứa nó.
    open: bool,
}

/// Các hộp cùng tầng của cả nội dung.
pub(crate) async fn top(reader: &mut Reader) -> Step<Vec<Boxed>> {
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
            open: length == 0,
        });
        at = end;
    }
    Ok(found)
}

/// Các hộp trong `bytes` (đã ở bộ nhớ, bắt đầu ở vị trí `base` của file).
pub(crate) fn inside(bytes: &[u8], base: u64) -> Step<Vec<(Boxed, Range<usize>)>> {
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
        let open = length == 0;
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
        found.push((Boxed { kind, start: base + at as u64, data: place, open }, data));
        at = end;
    }
    Ok(found)
}

/// Hộp thành hộp trống cùng độ dài.
pub(super) fn empty(edit: &mut InPlace, found: &Boxed) -> Step<()> {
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
                let drops = codestream(reader, found.data.clone()).await?;
                blanked(&mut plan, found.data, drops)?;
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
    let whole = 0..reader.size();
    let drops = codestream(reader, whole.clone()).await?;
    blanked(&mut plan, whole, drops)?;
    Ok(plan)
}

/// Thêm `range` vào `plan`, các khoảng `drops` (theo thứ tự) trong đó thành byte 0.
fn blanked(plan: &mut Plan, range: Range<u64>, drops: Vec<Range<u64>>) -> Step<()> {
    let mut from = range.start;
    for drop in drops {
        plan.keep(from..drop.start)?;
        plan.zeros(drop.end - drop.start)?;
        from = drop.end;
    }
    plan.keep(from..range.end)
}

/// Phần phải xoá của dòng mã JPEG 2000 ở `range`, theo thứ tự: chú thích trong đoạn đầu chung và đoạn đầu của từng khối ảnh, và
/// mọi thứ sau dấu kết thúc (`FF D9`).
pub(crate) async fn codestream(reader: &mut Reader, range: Range<u64>) -> Step<Vec<Range<u64>>> {
    reader.seek(range.start).await?;
    if reader.exact(2).await?[..] != [0xFF, 0x4F] {
        return refuse("it is not a JPEG 2000 codestream");
    }
    let mut drops = Vec::new();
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
                if at + 2 > range.end {
                    return refuse("its structure is damaged");
                }
                drops.push(at + 2..range.end);
                return Ok(drops);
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
        if mark[1] == 0x64 && end > at + 6 {
            if drops.len() >= COMMENTS_MAX {
                return refuse("it is made of too many fragments");
            }
            drops.push(at + 6..end);
        }
        at = end;
    }
    Ok(drops)
}

/// Chỗ của dấu `FF D9` đầu tiên từ vị trí đang đọc; không có thì `end`.
async fn finish(reader: &mut Reader, end: u64) -> Step<u64> {
    let mut before = 0;
    while reader.position() < end {
        let from = reader.position();
        let bytes = reader.peek(end - from).await?;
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
        reader.seek(from + bytes.len() as u64).await?;
    }
    Ok(end)
}

/// Giữ hộp loại `kept`, cắt hộp khác; phải có một hộp loại `picture`.
async fn cut(reader: &mut Reader, kept: &[&[u8; 4]], picture: &[&[u8; 4]]) -> Step<Plan> {
    let mut plan = Plan::default();
    let mut pictured = false;
    for found in top(reader).await? {
        if kept.contains(&&found.kind) {
            let shown = picture.contains(&&found.kind);
            if shown && found.open {
                return refuse("it does not say where the picture ends");
            }
            plan.keep(found.start..found.data.end)?;
            pictured |= shown;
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
    let (mut filmed, mut frames) = (false, Vec::new());
    for found in &boxes {
        match &found.kind {
            b"ftyp" => edit.keep(found.start..found.data.end)?,
            b"meta" if meta.is_none() => {
                edit.keep(found.start..found.data.end)?;
                meta = Some(found);
            }
            b"meta" => return refuse("its structure is damaged"),
            // Phim cắt thành nhiều đoạn, mỗi đoạn có mục lục khung riêng.
            b"moof" => return refuse("it is a film in fragments"),
            b"moov" if filmed => return refuse("its structure is damaged"),
            b"moov" => {
                filmed = true;
                edit.keep(found.start..found.data.end)?;
                reader.seek(found.data.start).await?;
                let bytes = reader.exact(found.data.end - found.data.start).await?;
                frames = movie(&bytes, found.data.start, reader.size(), &mut edit)?;
            }
            // Chỉ giữ chỗ mà ảnh hay khung hình dùng.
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
    // Nơi dữ liệu của một mục được nằm: trong `mdat`, trong hộp đằng nào cũng bị xoá, hay sau chỗ cắt. Theo thứ tự trong file.
    let rooms: Vec<Range<u64>> = boxes
        .iter()
        .filter(|found| !matches!(&found.kind, b"ftyp" | b"meta" | b"moov"))
        .map(|found| found.data.clone())
        .collect();
    match meta {
        Some(meta) => items(reader, (meta, &rooms), end, &mut edit).await?,
        None if !frames.is_empty() => {}
        None => return refuse("it holds no picture"),
    }
    if edit.spoils(&frames) || frames.iter().any(|frame| frame.end > end) {
        return refuse("its structure overlaps itself");
    }
    for frame in frames {
        edit.keep(frame)?;
    }
    edit.plan(end)
}

/// Vị trí của một mục.
#[derive(Default)]
struct Item {
    kind: [u8; 4],
    extents: Vec<Range<u64>>,
}

/// Đọc hộp `meta`: giữ byte của mục là ảnh, xoá mục chỉ mô tả ảnh; mục loại khác, hay mục chính không phải ảnh, thì từ chối. Nội
/// dung sau `end` sẽ bị cắt.
/// `rooms`: các chỗ ngoài `meta` mà xoá không đụng tới cấu trúc của file.
async fn items(
    reader: &mut Reader,
    (meta, rooms): (&Boxed, &[Range<u64>]),
    end: u64,
    edit: &mut InPlace,
) -> Step<()> {
    reader.seek(meta.data.start).await?;
    let bytes = reader.exact(meta.data.end - meta.data.start).await?;
    // 4 byte phiên bản và cờ rồi tới các hộp con.
    let Some(children) = bytes.get(4..) else { return refuse("its structure is damaged") };
    let mut found: HashMap<u64, Item> = HashMap::new();
    let mut store = None;
    let mut places = None;
    let mut links = None;
    let mut primary = None;
    let mut seen = Vec::new();
    let mut groups = HashSet::new();
    for (child, at) in inside(children, meta.data.start + 4)? {
        if !META_KEPT.contains(&&child.kind) {
            empty(edit, &child)?;
            continue;
        }
        // Mỗi bộ đọc lấy một hộp khác nhau trong hai hộp cùng loại.
        if seen.contains(&child.kind) {
            return refuse("its structure is damaged");
        }
        seen.push(child.kind);
        let data = &children[at.clone()];
        match &child.kind {
            b"iinf" => kinds(data, child.data.start, &mut found, edit)?,
            b"iloc" => places = Some(at),
            b"iref" => links = Some(at),
            b"hdlr" => named(&child, edit)?,
            b"dinf" => sources(data, child.data.start, edit)?,
            b"pitm" => {
                let width = if data.first() == Some(&0) { 2 } else { 4 };
                primary = Slice::big(data).number(4, width);
                edit.drop(
                    (child.data.start + 4 + width as u64).min(child.data.end)..child.data.end,
                )?;
            }
            b"idat" => store = Some(child.data.clone()),
            b"iprp" => properties(data, child.data.start, edit)?,
            b"grpl" => {
                for (group, at) in inside(data, child.data.start)? {
                    if GROUPS.contains(&&group.kind) {
                        // Bản và cờ, số của nhóm, số mục, từng mục; sau đó chỉ ảnh nhiều cỡ còn ghi thêm số.
                        let read = Slice::big(&data[at]);
                        groups.extend(read.number(4, 4));
                        let end = read.number(8, 4).map_or(8, |count| 12 + count * 4);
                        if &group.kind != b"pymd" {
                            edit.drop(
                                (group.data.start + end).min(group.data.end)..group.data.end,
                            )?;
                        }
                    } else {
                        empty(edit, &group)?;
                    }
                }
            }
            _ => {}
        }
    }
    let Some(places) = places else { return refuse("it holds no picture") };
    if locations(&children[places], store.clone(), reader.size(), &mut found).is_none() {
        return refuse("its structure is damaged");
    }
    if links.is_some_and(|links| !related(&children[links], &found, &groups)) {
        return refuse("its structure is damaged");
    }
    // `iden` là bản xoay, lật của ảnh khác, không có dữ liệu riêng.
    let shown = primary.and_then(|id| found.get(&id)).is_some_and(|item| {
        PICTURES.contains(&&item.kind) && (!item.extents.is_empty() || &item.kind == b"iden")
    });
    if !shown {
        return refuse("its main picture is missing or of a type that is not supported");
    }
    // Theo thứ tự trong file: `HashMap` trả thứ tự ngẫu nhiên, mà mỗi lần đọc lùi là một lần mở lại nguồn.
    let mut found: Vec<Item> = found.into_values().collect();
    found.sort_by_key(|item| item.extents.first().map(|extent| extent.start));
    let mut pictures = Vec::new();
    for item in &found {
        if PICTURES.contains(&&item.kind) {
            pictures.extend(item.extents.iter().cloned());
            for extent in &item.extents {
                edit.keep(extent.clone())?;
            }
        } else if DESCRIPTIONS.contains(&&item.kind) {
            let safe = |extent: &Range<u64>| {
                extent.is_empty()
                    || store.as_ref().is_some_and(|store| within(extent, store))
                    || rooms
                        .get(rooms.partition_point(|room| room.end < extent.end))
                        .is_some_and(|room| within(extent, room))
            };
            if !item.extents.iter().all(safe) {
                return refuse("its structure overlaps itself");
            }
            describes(item, edit)?;
        } else {
            return refuse("it holds an item of a type that is not supported");
        }
    }
    // Hình nằm trong hộp sắp bị xoá hay cắt, hay metadata khai chồng lên hình (vd độ dài 0: cả phần còn lại của file).
    if edit.spoils(&pictures) || pictures.iter().any(|picture| picture.end > end) {
        return refuse("its structure overlaps itself");
    }
    let whole = |item: &&Item| matches!(&item.kind, b"jpeg" | b"j2k1");
    if found.iter().any(|item| whole(&item)) && crossed(&pictures) {
        return refuse("its structure overlaps itself");
    }
    // Byte trong `idat` mà không ảnh nào dùng, như trong `mdat`.
    if let Some(store) = store {
        let mut from = store.start;
        for picture in merged(pictures.clone(), 0) {
            if picture.end > from && picture.start < store.end {
                edit.drop(from..picture.start)?;
                from = picture.end;
            }
        }
        edit.drop(from..store.end)?;
    }
    // Hai kiểu nén mà dữ liệu là một file ảnh riêng, có thể mang metadata của chính nó.
    let mut read = HashSet::new();
    for item in found.iter().filter(whole) {
        let [range] = &item.extents[..] else {
            return refuse("its structure is not supported");
        };
        // Nhiều mục trỏ cùng một ảnh: đọc một lần.
        if !read.insert((item.kind, range.start, range.end)) {
            continue;
        }
        let payloads = match &item.kind {
            b"jpeg" => jpeg::scan(reader, range.clone()).await?.payloads,
            _ => codestream(reader, range.clone()).await?,
        };
        for payload in payloads {
            edit.drop(payload)?;
        }
    }
    Ok(())
}

fn within(inner: &Range<u64>, outer: &Range<u64>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

/// Tên người đọc được của bộ xử lý, ở cuối hộp `hdlr`: chữ tự do, không bộ giải mã nào cần.
pub(super) fn named(found: &Boxed, edit: &mut InPlace) -> Step<()> {
    /// Loại của bộ xử lý, sau bản, cờ và một chỗ để dành; sau nó là chỗ để dành nữa rồi tới tên.
    const KIND: Range<u64> = 8..12;
    let at = |offset: u64| (found.data.start + offset).min(found.data.end);
    edit.drop(at(4)..at(KIND.start))?;
    edit.drop(at(KIND.end)..found.data.end)
}

/// Nơi để dữ liệu (hộp `dinf`): dữ liệu luôn ở chính file này, nên địa chỉ và tên ở đây chỉ là chữ. Giữ số mục, xoá phần chữ.
pub(super) fn sources(data: &[u8], base: u64, edit: &mut InPlace) -> Step<()> {
    for (found, at) in inside(data, base)? {
        if &found.kind != b"dref" {
            empty(edit, &found)?;
            continue;
        }
        // Bản, cờ và số mục, rồi tới các mục; mỗi mục có 4 byte bản và cờ.
        let Some(entries) = data[at].get(8..) else { return refuse("its structure is damaged") };
        for (entry, _) in inside(entries, found.data.start + 8)? {
            edit.drop((entry.data.start + 4).min(entry.data.end)..entry.data.end)?;
        }
    }
    Ok(())
}

/// Quan hệ giữa các mục (hộp `iref`): mỗi hộp con đúng là một danh sách số của mục hay nhóm mục (`groups`) có thật, không thừa byte
/// nào. Hộp con không xoá được: vài bộ đọc đi qua chúng theo số mục ghi bên trong, không theo độ dài hộp.
fn related(data: &[u8], found: &HashMap<u64, Item>, groups: &HashSet<u64>) -> bool {
    let (Some(version), Some(lists)) = (data.first(), data.get(4..)) else { return false };
    let width = if *version == 0 { 2 } else { 4 };
    let Ok(lists) = inside(lists, 0).map(|boxes| boxes.into_iter().map(|(_, at)| &lists[at]))
    else {
        return false;
    };
    let real = |list: &[u8]| {
        let read = Slice::big(list);
        let known = |at: usize| {
            let id = read.number(at, width);
            id.is_some_and(|id| found.contains_key(&id) || groups.contains(&id))
        };
        let count = read.number(width, 2).and_then(|count| usize::try_from(count).ok())?;
        let exact = list.len() == width + 2 + count * width;
        Some(exact && known(0) && (0..count).all(|index| known(width + 2 + index * width)))
    };
    lists.into_iter().all(|list| real(list) == Some(true))
}

/// Xoá mục chỉ mô tả ảnh.
fn describes(item: &Item, edit: &mut InPlace) -> Step<()> {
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
    Ok(())
}

/// Loại của từng mục (hộp `iinf`).
fn kinds(data: &[u8], base: u64, found: &mut HashMap<u64, Item>, edit: &mut InPlace) -> Step<()> {
    let version = data.first().copied().unwrap_or_default();
    let skip = if version == 0 { 6 } else { 8 };
    let Some(entries) = data.get(skip..) else { return refuse("its structure is damaged") };
    for (entry, at) in inside(entries, base + skip as u64)? {
        if &entry.kind != b"infe" {
            empty(edit, &entry)?;
            continue;
        }
        let data = entry.data;
        let entry = &entries[at];
        let read = Slice::big(entry);
        let (id, kind, name) = match entry.first() {
            Some(2) => (read.number(4, 2), read.tag(8), 12),
            Some(3) => (read.number(4, 4), read.tag(10), 14),
            // Bản cũ không nêu loại: không biết nó là gì.
            _ => (read.number(4, 2), Some([0; 4]), 0),
        };
        let (Some(id), Some(mut kind)) = (id, kind) else {
            return refuse("its structure is damaged");
        };
        if &kind == b"mime" {
            // Sau loại là tên rồi tới kiểu MIME, đều kết thúc bằng byte 0. Kiểu `image/…` là hình, không phải mô tả.
            let mut texts = entry.get(name..).unwrap_or_default().split(|&byte| byte == 0);
            let mime = texts.nth(1).unwrap_or_default();
            if mime.get(..6).is_some_and(|group| group.eq_ignore_ascii_case(b"image/")) {
                kind = [0; 4];
            }
        }
        // Tên của mục, và kiểu MIME của mục sắp bị xoá: chữ tự do.
        let texts = data.start + name as u64;
        edit.drop(texts.min(data.end)..data.end)?;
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
    // Mỗi mục có tên ở `iinf`, mà hộp đó cũng không quá chừng này mục.
    let count = take(wide).filter(|count| *count <= BOXES_MAX as u64)?;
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

/// Thuộc tính của ảnh: giữ thứ cần để hiện ảnh ([`PROPERTIES`]), phần khác (chữ mô tả, giờ chụp, toạ độ bản đồ, phần riêng) thành
/// byte 0. Thứ tự của thuộc tính là số hiệu của nó nên không cắt.
fn properties(data: &[u8], base: u64, edit: &mut InPlace) -> Step<()> {
    for (container, at) in inside(data, base)? {
        if &container.kind != b"ipco" {
            // `ipma`: thuộc tính nào của mục nào.
            if &container.kind != b"ipma" {
                empty(edit, &container)?;
            }
            continue;
        }
        for (property, _) in inside(&data[at], container.data.start)? {
            if !PROPERTIES.contains(&&property.kind) {
                edit.drop(property.data)?;
            }
        }
    }
    Ok(())
}
