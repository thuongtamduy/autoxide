//! Ảnh nằm trong chữ (SVG, HTML, CSS, sơ đồ của draw.io…): tìm theo NỘI DUNG, không theo cú pháp của địa chỉ `data:`.
//!
//! - Chuỗi base64 dài: giải mã, nhận loại bằng chữ ký, làm sạch như file của nó rồi viết lại đúng chỗ đó.
//! - Khối mô tả (`<metadata>`, `<rdf:RDF>`, `<x:xmpmeta>`) của SVG viết thẳng: cắt tại chỗ.
//!
//! Mỗi ký tự được đọc qua mọi lớp mã hoá ([`unit`]): ký hiệu XML (kể cả lồng nhau `&amp;lt;`), mã phần trăm, mã của CSS và
//! JavaScript. Nhờ vậy ảnh viết ở đâu, bằng cách nào, có nhãn hay không đều được thấy, và byte còn lại giữ nguyên. Đi qua chữ đúng một
//! lượt, nên thời gian tăng đều theo cỡ file.

use std::ops::Range;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use bytes::Bytes;

use super::plan::Plan;
use super::reader::{Reader, Step, refuse};
use super::svg;

/// Ảnh nhúng trong ảnh nhúng sâu nhất.
const NESTED_MAX: usize = 3;
/// Số chữ base64 ít nhất của một ảnh có toạ độ.
const SHORTEST: usize = 40;
/// Chuỗi base64 bị ngắt dòng thì dòng đầu dài ít nhất chừng này chữ; ngắn hơn là câu chữ thường.
const LINE: usize = 16;
/// Tên phần tử dài nhất được xem.
const NAME_MAX: usize = 64;

/// Base64 có hay thiếu dấu `=` cuối.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Thêm `source[range]` vào `plan`, ảnh nằm trong đó thay bằng bản sạch.
pub(crate) async fn clean(
    outer: &mut Reader,
    source: &Bytes,
    range: Range<usize>,
    nested: usize,
    plan: &mut Plan,
) -> Step<()> {
    outer.spend(range.len() as u64).await?;
    let text = &source[..range.end];
    let mut unclosed = [false; DESCRIPTIONS.len()];
    let mut letters = Vec::new();
    let (mut from, mut at) = (range.start, range.start);
    while at < range.end {
        let (character, length) = unit(&text[at..]);
        if character == b'<'
            && let Some(end) = description(text, at + length, &mut unclosed)
        {
            keep(plan, source, from..at)?;
            (from, at) = (end, end);
        } else if is_letter(character) {
            let run = run(text, at, &mut letters);
            if letters.len() >= SHORTEST
                && let Some(clean) = picture(outer, &letters, &text[..at], nested).await?
            {
                keep(plan, source, from..at)?;
                plan.insert(STANDARD.encode(clean))?;
                from = run.end;
            }
            at = run.next;
        } else {
            at += length;
        }
    }
    keep(plan, source, from..range.end)
}

/// Giữ `source[range]`. Toạ độ viết ngoài phần mô tả: không phần mềm vẽ nào làm vậy, không đoán. Ảnh điểm viết bằng mã phần trăm thay
/// vì base64 cũng vậy.
fn keep(plan: &mut Plan, source: &[u8], range: Range<usize>) -> Step<()> {
    let named = |name: &[u8]| {
        source[range.clone()].windows(name.len()).any(|window| window.eq_ignore_ascii_case(name))
    };
    if named(b"GPSLatitude") || named(b"GPSLongitude") {
        return refuse("it names a location outside its metadata");
    }
    if named(b"%FF%D8%FF") || named(b"%89PNG") || named(b"%89%50%4E%47") {
        return refuse("a picture inside it cannot be read");
    }
    plan.keep(range.start as u64..range.end as u64)
}

/// Bản sạch của ảnh hay chữ mà chuỗi base64 `letters` chứa; `None`: không có gì phải bỏ. `before`: phần chữ đứng trước nó.
async fn picture(
    outer: &mut Reader,
    letters: &[u8],
    before: &[u8],
    nested: usize,
) -> Step<Option<Vec<u8>>> {
    // Thừa một chữ (chuỗi bị cắt cụt): phần trước vẫn đọc được.
    let whole = letters.len() - usize::from(letters.len() % 4 == 1);
    let Ok(content) = LENIENT.decode(&letters[..whole]) else { return Ok(None) };
    let content = Bytes::from(content);
    let label = &before[before.len().saturating_sub(64)..];
    let label = label.strip_suffix(b",").unwrap_or_default();
    let says = |word: &[u8]| label.windows(word.len()).any(|text| text.eq_ignore_ascii_case(word));
    // Chữ ký chỉ có vài byte (BMP, ICO) thì phải có nhãn đi kèm mới tin.
    let image = super::format(&content, says(b"image/") || says(b"base64")).is_some();
    let drawn = !image && svg::is_svg(&content) == Some(true);
    let words = !content.contains(&0);
    let wide = [&b"\xFF\xFE"[..], b"\xFE\xFF", b"<\0", b"\0<"];
    if !image && !drawn && wide.iter().any(|start| content.starts_with(start)) {
        return refuse("its text is not UTF-8");
    }
    if !image && !drawn && !words {
        if says(b"image/") {
            return refuse("a picture inside it is of a type that is not supported");
        }
        // Font và thứ nhị phân khác.
        return Ok(None);
    }
    if nested >= NESTED_MAX {
        // Mã băm, chữ ký số… giải ra thứ không phải chữ.
        let nothing = !image && !drawn && !content.is_ascii();
        return if nothing { Ok(None) } else { refuse("it holds pictures inside pictures") };
    }
    let mut reader = outer.inside(content.clone());
    // `Box::pin`: chữ nhúng chữ gọi lại chính hàm này; future đệ quy phải nằm sau con trỏ mới có cỡ xác định.
    let clean = if image {
        Box::pin(super::plan_of(&mut reader, "image/*", nested + 1)).await?
    } else if drawn {
        Some(Box::pin(svg::plan(&mut reader, nested + 1)).await?)
    } else {
        let mut plan = Plan::default();
        let whole = 0..content.len();
        Box::pin(self::clean(&mut reader, &content, whole, nested + 1, &mut plan)).await?;
        Some(plan)
    };
    outer.resume(&reader);
    let clean = clean.filter(|clean| !clean.is_whole(content.len() as u64));
    Ok(clean.map(|clean| clean.apply(&content)))
}

fn is_letter(character: u8) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, b'+' | b'/')
}

/// Một chuỗi base64 trong chữ.
struct Run {
    /// Ngay sau chữ cuối của nó.
    end: usize,
    /// Chỗ đọc tiếp.
    next: usize,
}

/// Đọc chuỗi base64 bắt đầu ở `start` vào `letters`, bỏ qua chỗ ngắt dòng.
fn run(text: &[u8], start: usize, letters: &mut Vec<u8>) -> Run {
    letters.clear();
    let (mut at, mut end) = (start, start);
    // Số chữ và chỗ hết của phần trước lần ngắt gần nhất.
    let mut broken = None;
    while at < text.len() {
        let (character, length) = unit(&text[at..]);
        if is_letter(character) {
            letters.push(character);
        } else if character == b'=' {
            // Dấu lấp chỗ trống: hết chuỗi.
            while at < text.len() {
                let (character, length) = unit(&text[at..]);
                if character != b'=' {
                    break;
                }
                at += length;
            }
            return Run { end: at, next: at };
        } else if character.is_ascii_whitespace() && letters.len() >= LINE {
            if end == at {
                broken = Some((letters.len(), end));
            }
            at += length;
            continue;
        } else {
            break;
        }
        at += length;
        end = at;
    }
    // `srcset="data:… 2x"`: cỡ ảnh đứng sau địa chỉ, không thuộc chuỗi.
    if let Some((count, before)) = broken
        && let [first, .., b'x' | b'w'] = letters[count..]
        && first.is_ascii_digit()
        && letters.len() - count <= 6
    {
        letters.truncate(count);
        end = before;
    }
    Run { end, next: at }
}

/// Phần tử chỉ mô tả ảnh.
const DESCRIPTIONS: [&[u8]; 3] = [b"metadata", b"RDF", b"xmpmeta"];

/// Thẻ có tên `name` (kể cả tiền tố không gian tên) chỉ mô tả ảnh: thứ tự của nó trong [`DESCRIPTIONS`].
pub(crate) fn describes(name: &[u8]) -> Option<usize> {
    let local = name.rsplit(|&byte| byte == b':').next().unwrap_or_default();
    DESCRIPTIONS.iter().position(|kind| local.eq_ignore_ascii_case(kind))
}

/// Chỗ hết của phần tử mô tả có dấu `<` đứng ngay trước `at`; `None`: không phải, hay không có thẻ đóng. `unclosed`: loại đã
/// biết là không còn thẻ đóng nào phía sau, để không tìm lại.
fn description(text: &[u8], at: usize, unclosed: &mut [bool]) -> Option<usize> {
    let kind = describes(&name(text, at))?;
    if unclosed[kind] {
        return None;
    }
    let mut previous = 0;
    let mut opened = false;
    let mut at = at;
    while at < text.len() {
        let (character, length) = unit(&text[at..]);
        at += length;
        match character {
            // Thẻ tự đóng.
            b'>' if !opened && previous == b'/' => return Some(at),
            b'>' => opened = true,
            b'<' if opened => {
                let (slash, length) = unit(&text[at..]);
                if slash == b'/' && describes(&name(text, at + length)) == Some(kind) {
                    return find(text, at, b'>');
                }
            }
            _ => {}
        }
        previous = character;
    }
    unclosed[kind] = true;
    None
}

/// Tên thẻ ở `at`; rỗng nếu dài quá mức của một tên thật.
fn name(text: &[u8], mut at: usize) -> Vec<u8> {
    let mut name = Vec::new();
    while at < text.len() && name.len() < NAME_MAX {
        let (character, length) = unit(&text[at..]);
        if !(character.is_ascii_alphanumeric() || matches!(character, b':' | b'-' | b'_' | b'.')) {
            break;
        }
        name.push(character);
        at += length;
    }
    name
}

/// Ngay sau ký tự `wanted` đầu tiên từ `at`.
fn find(text: &[u8], mut at: usize, wanted: u8) -> Option<usize> {
    while at < text.len() {
        let (character, length) = unit(&text[at..]);
        at += length;
        if character == wanted {
            return Some(at);
        }
    }
    None
}

/// Số lớp mã hoá chồng nhau tối đa của một ký tự.
const LAYERS: usize = 8;

/// Ký tự ở đầu `text` sau khi giải mọi lớp mã hoá, và số byte viết ra nó. Ký tự ngoài ASCII: `0xFF`; hết chữ: `(0, 0)`.
fn unit(text: &[u8]) -> (u8, usize) {
    let ascii = |code: u32| u8::try_from(code).ok().filter(u8::is_ascii).unwrap_or(0xFF);
    let Some(&(mut character)) = text.first() else { return (0, 0) };
    let mut length = 1;
    for _ in 0..LAYERS {
        let rest = &text[length..];
        let decoded = match character {
            b'&' => reference(rest),
            b'%' => rest.get(..2).and_then(hex).map(|code| (code, 2)),
            b'\\' => escape(rest),
            _ => None,
        };
        let Some((code, more)) = decoded else { break };
        character = ascii(code);
        length += more;
    }
    (character, length)
}

fn hex(digits: &[u8]) -> Option<u32> {
    let digits = digits.iter().all(u8::is_ascii_hexdigit).then_some(digits)?;
    std::str::from_utf8(digits).ok().and_then(|digits| u32::from_str_radix(digits, 16).ok())
}

/// Ký hiệu XML sau dấu `&` (`#58;`, `#x3a;`, `amp;`); `None`: không biết.
fn reference(rest: &[u8]) -> Option<(u32, usize)> {
    /// Dài nhất kể cả số 0 thừa ở đầu.
    const LONGEST: usize = 32;
    let end = rest.iter().take(LONGEST).position(|&byte| byte == b';')?;
    let code = match &rest[..end] {
        [b'#', b'x' | b'X', digits @ ..] => hex(digits)?,
        [b'#', digits @ ..] => std::str::from_utf8(digits).ok()?.parse().ok()?,
        // Năm ký hiệu của XML, và vài ký hiệu của HTML cho dấu câu trong địa chỉ.
        name => u32::from(match name {
            b"amp" => b'&',
            b"lt" => b'<',
            b"gt" => b'>',
            b"quot" => b'"',
            b"apos" => b'\'',
            b"sol" => b'/',
            b"plus" => b'+',
            b"equals" => b'=',
            b"comma" => b',',
            b"Tab" => b'\t',
            b"NewLine" => b'\n',
            _ => return None,
        }),
    };
    Some((code, end + 1))
}

/// Mã sau dấu `\` của CSS (`2b `, xuống dòng) và JavaScript (`/`, `n`, `x2b`, `u002b`).
fn escape(rest: &[u8]) -> Option<(u32, usize)> {
    match rest.first()? {
        b'\n' | b'\r' | b'n' | b'r' | b't' => Some((u32::from(b'\n'), 1)),
        b'/' => Some((u32::from(b'/'), 1)),
        b'x' => Some((hex(rest.get(1..3)?)?, 3)),
        b'u' => Some((hex(rest.get(1..5)?)?, 5)),
        _ => {
            let digits = rest.iter().take(6).take_while(|byte| byte.is_ascii_hexdigit()).count();
            let space = usize::from(rest.get(digits).is_some_and(u8::is_ascii_whitespace));
            Some((hex(&rest[..digits]).filter(|_| digits > 0)?, digits + space))
        }
    }
}
