//! Phần phim (`moov`) của ảnh động HEIF / AVIF: chỉ giữ hộp cần để chiếu và chỗ của từng khung hình. Trong hộp được giữ, chữ tự do
//! và byte thừa thành 0, quan hệ giữa các track chỉ được mang số của track có thật.

use std::collections::HashSet;
use std::ops::Range;

use super::boxes::{Boxed, empty, inside, named, sources};
use super::bytes::Slice;
use super::plan::InPlace;
use super::reader::{Step, refuse};

/// Kiểu nén của khung hình trong ảnh động: dữ liệu khung không phải là một file ảnh riêng mang metadata của chính nó.
const FRAMES: [&[u8; 4]; 7] = [b"hvc1", b"hev1", b"av01", b"avc1", b"avc3", b"vvc1", b"vvi1"];

/// Hộp cần để chiếu ảnh động: giờ của khung, cỡ, quan hệ giữa các track, mục lục khung. Hộp khác trong `moov` thành hộp trống.
const FILM_KEPT: [&[u8; 4]; 29] = [
    b"mvhd", b"trak", b"tkhd", b"tref", b"trgr", b"edts", b"mdia", b"mdhd", b"hdlr", b"elng",
    b"minf", b"vmhd", b"nmhd", b"dinf", b"stbl", b"stsd", b"stts", b"ctts", b"cslg", b"stsc",
    b"stsz", b"stco", b"co64", b"stss", b"stsh", b"sdtp", b"sbgp", b"sgpd", b"subs",
];
/// Phần đầu cố định của mô tả một kiểu khung, rồi tới các hộp con; và hộp con cần để giải nén, hiện đúng màu và hướng.
const FRAME_HEADER: usize = 78;
/// Tên bộ nén trong phần đó: chữ tự do.
const FRAME_CODEC: Range<u64> = 42..74;
const FRAME_KEPT: [&[u8; 4]; 17] = [
    b"hvcC", b"lhvC", b"av1C", b"avcC", b"vvcC", b"colr", b"pasp", b"clap", b"btrt", b"ccst",
    b"auxi", b"clli", b"mdcv", b"cclv", b"amve", b"irot", b"imir",
];

/// Phần `moov` của ảnh động: chỉ nhận track hình; hộp không cần để chiếu thành hộp trống. Trả chỗ của mọi khung hình:
/// byte khác trong `mdat` (EXIF, XMP mà `meta` của track khai, phần không ai khai) không được giữ.
pub(super) fn movie(
    bytes: &[u8],
    base: u64,
    size: u64,
    edit: &mut InPlace,
) -> Step<Vec<Range<u64>>> {
    let mut frames = Vec::new();
    let mut links = Links::default();
    for (found, at) in inside(bytes, base)? {
        if !FILM_KEPT.contains(&&found.kind) {
            empty(edit, &found)?;
        } else if &found.kind == b"trak" {
            track(&bytes[at], found.data.start, size, edit, (&mut frames, &mut links))?;
        } else if &found.kind == b"mvhd" {
            undated(&found, &bytes[at], edit)?;
        }
    }
    links.check(edit)?;
    Ok(frames)
}

/// Quan hệ giữa các track, xét khi đã biết số của mọi track.
#[derive(Default)]
struct Links<'a> {
    tracks: HashSet<u32>,
    /// Từng hộp con của các hộp `tref`, và nội dung của nó.
    lists: Vec<(Boxed, &'a [u8])>,
}

impl Links<'_> {
    fn check(self, edit: &mut InPlace) -> Step<()> {
        for (found, list) in self.lists {
            let (ids, rest) = list.as_chunks::<4>();
            let real = ids.iter().all(|id| self.tracks.contains(&u32::from_be_bytes(*id)));
            if real && rest.is_empty() {
                continue;
            }
            // Kênh trong suốt tìm track của nó ở đây: xoá đi thì ảnh hiện sai.
            if matches!(&found.kind, b"auxl" | b"prem") {
                return refuse("its structure is damaged");
            }
            empty(edit, &found)?;
        }
        Ok(())
    }
}

/// Bảng dời giờ (hộp `edts`): chỉ giữ các hàng của bảng.
fn edits(data: &[u8], base: u64, edit: &mut InPlace) -> Step<()> {
    for (found, at) in inside(data, base)? {
        if &found.kind != b"elst" {
            empty(edit, &found)?;
            continue;
        }
        let data = &data[at];
        let row = if data.first() == Some(&0) { 12 } else { 20 };
        let rows = Slice::big(data).number(4, 4).map(|rows| 8 + rows * row);
        let Some(end) = rows.filter(|end| *end <= data.len() as u64) else {
            return refuse("its structure is damaged");
        };
        edit.drop(found.data.start + end..found.data.end)?;
    }
    Ok(())
}

/// Xoá giờ tạo và giờ sửa ở đầu hộp `found` (`mvhd`, `tkhd`, `mdhd`) có nội dung `data`: với máy ảnh đó là giờ chụp.
fn undated(found: &Boxed, data: &[u8], edit: &mut InPlace) -> Step<()> {
    // Bản 0 ghi mỗi giờ bằng 4 byte, bản sau bằng 8 byte.
    let end = if data.first() == Some(&0) { 12 } else { 20 };
    if data.len() < end {
        return refuse("its structure is damaged");
    }
    edit.drop(found.data.start + 4..found.data.start + end as u64)
}

/// Mục lục khung hình của một track: các bảng, mỗi bảng có đúng một.
#[derive(Default)]
struct Samples<'a> {
    kinds: Option<(&'a [u8], u64)>,
    /// Cỡ của từng khung.
    sizes: Option<&'a [u8]>,
    /// Số khung trong từng cụm.
    runs: Option<&'a [u8]>,
    /// Vị trí của từng cụm, và độ rộng của một vị trí.
    places: Option<(&'a [u8], usize)>,
}

/// Một track: như [`movie`], thêm chỗ các khung của nó vào `frames`, số và quan hệ của nó vào `links`.
fn track<'a>(
    bytes: &'a [u8],
    base: u64,
    size: u64,
    edit: &mut InPlace,
    (frames, links): (&mut Vec<Range<u64>>, &mut Links<'a>),
) -> Step<()> {
    let mut samples = Samples::default();
    let mut pending = vec![(bytes, base)];
    while let Some((bytes, base)) = pending.pop() {
        for (found, at) in inside(bytes, base)? {
            if !FILM_KEPT.contains(&&found.kind) {
                if &found.kind == b"stz2" {
                    return refuse("its structure is not supported");
                }
                empty(edit, &found)?;
                continue;
            }
            let data = &bytes[at];
            let twice = match &found.kind {
                b"mdia" | b"minf" | b"stbl" => {
                    pending.push((data, found.data.start));
                    false
                }
                b"hdlr" => {
                    let handler = Slice::big(data).tag(8);
                    if !handler.is_some_and(|kind| matches!(&kind, b"pict" | b"vide" | b"auxv")) {
                        return refuse("it holds more than pictures");
                    }
                    named(&found, edit)?;
                    false
                }
                b"tkhd" | b"mdhd" => {
                    undated(&found, data, edit)?;
                    if &found.kind == b"tkhd" {
                        // Ngay sau hai giờ mà `undated` đã xoá.
                        let at = if data.first() == Some(&0) { 12 } else { 20 };
                        links.tracks.extend(Slice::big(data).u32(at));
                    }
                    false
                }
                b"dinf" => {
                    sources(data, found.data.start, edit)?;
                    false
                }
                b"edts" => {
                    edits(data, found.data.start, edit)?;
                    false
                }
                b"tref" => {
                    let lists = inside(data, found.data.start)?;
                    links.lists.extend(lists.into_iter().map(|(list, at)| (list, &data[at])));
                    false
                }
                // Mỗi nhóm track: bản và cờ, số của nhóm.
                b"trgr" => {
                    for (group, _) in inside(data, found.data.start)? {
                        edit.drop((group.data.start + 8).min(group.data.end)..group.data.end)?;
                    }
                    false
                }
                b"stsd" => samples.kinds.replace((data, found.data.start)).is_some(),
                b"stsz" => samples.sizes.replace(data).is_some(),
                b"stsc" => samples.runs.replace(data).is_some(),
                b"stco" => samples.places.replace((data, 4)).is_some(),
                b"co64" => samples.places.replace((data, 8)).is_some(),
                _ => false,
            };
            if twice {
                return refuse("its structure is damaged");
            }
        }
    }
    let Some((Some(kinds), base)) = samples.kinds.map(|(data, base)| (data.get(8..), base)) else {
        return refuse("its structure is damaged");
    };
    for (entry, at) in inside(kinds, base + 8)? {
        if !FRAMES.contains(&&entry.kind) {
            return refuse("its frames are of a type that is not supported");
        }
        let Some(parts) = kinds[at].get(FRAME_HEADER..) else {
            return refuse("its structure is damaged");
        };
        let codec = entry.data.start + FRAME_CODEC.start..entry.data.start + FRAME_CODEC.end;
        edit.drop(codec)?;
        for (part, _) in inside(parts, entry.data.start + FRAME_HEADER as u64)? {
            if !FRAME_KEPT.contains(&&part.kind) {
                empty(edit, &part)?;
            }
        }
    }
    match chunks(&samples, size, frames)? {
        Some(()) => Ok(()),
        None => refuse("its structure is damaged"),
    }
}

/// Thêm chỗ của từng cụm khung vào `frames`; `None`: mục lục thiếu, hỏng hay trỏ ra ngoài file. Đi qua mỗi bảng đúng một lượt.
fn chunks(samples: &Samples<'_>, size: u64, frames: &mut Vec<Range<u64>>) -> Step<Option<()>> {
    let (Some(sizes), Some(runs), Some((places, width))) =
        (samples.sizes, samples.runs, samples.places)
    else {
        return Ok(None);
    };
    let (sizes, runs, places) = (Slice::big(sizes), Slice::big(runs), Slice::big(places));
    // Mọi khung cùng cỡ thì cỡ ghi một lần, không có bảng.
    let (same, count) = (sizes.number(4, 4), sizes.number(8, 4));
    let (Some(same), Some(mut left), Some(total), Some(rows)) =
        (same, count, places.number(4, 4), runs.number(4, 4))
    else {
        return Ok(None);
    };
    // Vị trí ngay sau hàng cuối của `runs`.
    let rows = rows.saturating_mul(12).saturating_add(8);
    let mut next_size = 12;
    // Số khung mỗi cụm, và hàng của bảng áp dụng từ cụm kế.
    let (mut each, mut run) = (0, 8);
    for chunk in 0..total {
        if left == 0 {
            break;
        }
        match runs.number(run, 4).filter(|_| (run as u64) < rows) {
            Some(first) if first == chunk + 1 => {
                each = runs.number(run + 4, 4).unwrap_or_default();
                run += 12;
            }
            // Hàng không theo thứ tự: không biết cụm này có mấy khung.
            Some(first) if first <= chunk => return Ok(None),
            _ => {}
        }
        let held = left.min(each);
        left -= held;
        let mut length = same.saturating_mul(held);
        if same == 0 {
            for _ in 0..held {
                let Some(one) = sizes.number(next_size, 4) else { return Ok(None) };
                length += one;
                next_size += 4;
            }
        }
        // Bảng dài bao nhiêu do file khai: hết byte thật thì dừng ở đây, nên không lặp quá cỡ của bảng.
        let Some(start) = places.number(8 + chunk as usize * width, width) else { return Ok(None) };
        let Some(end) = start.checked_add(length).filter(|end| *end <= size) else {
            return Ok(None);
        };
        InPlace::add(frames, start..end)?;
    }
    Ok((left == 0).then_some(()))
}
