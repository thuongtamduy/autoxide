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
    let mut place = Place::new(range.len());
    let mut letters = Vec::new();
    // Dấu phẩy ngay trước chỗ đang đọc, không kể khoảng trắng: nhãn của một địa chỉ `data:` đứng trước nó.
    let mut comma = None;
    let (mut from, mut at) = (range.start, range.start);
    while at < range.end {
        let (character, length) = unit(&text[at..]);
        if character == b'<'
            && let Some(end) = place.description(text, at, length)?
        {
            keep(plan, source, from..at)?;
            (from, at) = (end, end);
        } else if is_letter(character) {
            let label = Label::before(text, comma.take());
            let run = run(text, at, label.named(), &mut letters);
            if letters.len() >= SHORTEST
                && let Some(clean) = picture(outer, &letters, &label, nested).await?
            {
                keep(plan, source, from..at)?;
                plan.insert(STANDARD.encode(clean))?;
                from = run.end;
            }
            at = run.next;
        } else {
            place.pass(text[at], length);
            if character == b',' {
                comma = Some(at);
            } else if !character.is_ascii_whitespace() {
                comma = None;
            }
            at += length;
        }
    }
    keep(plan, source, from..range.end)
}

/// Phần chữ đứng ngay trước một chuỗi base64 và dấu phẩy của nó (`data:image/png;base64`).
struct Label<'a>(&'a [u8]);

impl<'a> Label<'a> {
    fn before(text: &'a [u8], comma: Option<usize>) -> Self {
        Label(comma.map_or(&[], |comma| &text[comma.saturating_sub(64)..comma]))
    }

    fn says(&self, word: &[u8]) -> bool {
        self.0.windows(word.len()).any(|text| text.eq_ignore_ascii_case(word))
    }

    /// Thứ đứng sau là một ảnh hay một file, không phải câu chữ.
    fn named(&self) -> bool {
        self.says(b"image/") || self.says(b"base64")
    }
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

/// Bản sạch của ảnh hay chữ mà chuỗi base64 `letters` chứa; `None`: không có gì phải bỏ.
async fn picture(
    outer: &mut Reader,
    letters: &[u8],
    label: &Label<'_>,
    nested: usize,
) -> Step<Option<Vec<u8>>> {
    // Thừa một chữ (chuỗi bị cắt cụt): phần trước vẫn đọc được.
    let whole = letters.len() - usize::from(letters.len() % 4 == 1);
    let Ok(content) = LENIENT.decode(&letters[..whole]) else { return Ok(None) };
    let content = Bytes::from(content);
    // Chữ ký chỉ có vài byte (BMP, ICO) thì phải có nhãn đi kèm mới tin.
    let image = super::format(&content, label.named()).is_some();
    let drawn = !image && svg::is_svg(&content) == Some(true);
    let words = !content.contains(&0);
    if !image && !drawn && is_wide(&content) {
        return refuse("its text is not UTF-8");
    }
    if !image && !drawn && !words {
        if label.says(b"image/") {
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

/// Đọc chuỗi base64 bắt đầu ở `start` vào `letters`, bỏ qua chỗ ngắt dòng. `named`: có nhãn đứng trước, nên dòng đầu ngắn tới
/// đâu cũng thuộc chuỗi.
fn run(text: &[u8], start: usize, named: bool, letters: &mut Vec<u8>) -> Run {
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
        } else if character.is_ascii_whitespace() && (named || letters.len() >= LINE) {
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
    // `srcset="data:… 2x"`: cỡ ảnh đứng sau địa chỉ, không thuộc chuỗi. Cỡ lẻ (`1.5x`) thì chuỗi dừng ở dấu chấm.
    if let Some((count, before)) = broken {
        let tail = &letters[count..];
        let whole = matches!(tail, [first, .., b'x' | b'w'] if first.is_ascii_digit());
        let decimal = tail.iter().all(u8::is_ascii_digit) && text.get(at) == Some(&b'.');
        if (whole || decimal) && !tail.is_empty() && tail.len() <= 6 {
            letters.truncate(count);
            end = before;
        }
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

/// Chỗ đang đọc trong lớp chữ ngoài cùng, để không cắt một khối mô tả vắt qua ranh giới của lớp đó.
struct Place {
    /// Trong một thẻ viết thẳng, và dấu nháy của thuộc tính đang mở.
    tag: bool,
    quote: Option<u8>,
    /// Hết thuộc tính hay đoạn chữ đang đọc; `0`: chưa tìm.
    limit: usize,
    /// Loại mô tả đã biết là không còn thẻ đóng phía sau, để không tìm lại: ở lớp ngoài cùng, và trong đoạn đang đọc.
    unclosed: [[bool; DESCRIPTIONS.len()]; 2],
    /// Số ký tự còn được dò: các phép dò trên không lặp lại, đây là chốt cuối để thời gian không bao giờ tăng theo bình phương.
    work: usize,
}

impl Place {
    fn new(length: usize) -> Self {
        let unclosed = [[false; DESCRIPTIONS.len()]; 2];
        let work = length.saturating_mul(16).saturating_add(1024);
        Place { tag: false, quote: None, limit: 0, unclosed, work }
    }

    /// Đi qua ký tự viết bằng `length` byte, byte đầu là `byte`.
    fn pass(&mut self, byte: u8, length: usize) {
        let before = (self.tag, self.quote);
        match (byte, self.quote) {
            _ if length != 1 => {}
            (b'<', None) => self.tag = true,
            // `<![CDATA[`: sau đó là chữ.
            (b'>' | b'[', None) => self.tag = false,
            (b'"' | b'\'', None) if self.tag => self.quote = Some(byte),
            (_, Some(quote)) if byte == quote => self.quote = None,
            _ => {}
        }
        if before != (self.tag, self.quote) {
            self.limit = 0;
        }
    }

    /// Chỗ hết của phần tử mô tả mở bằng dấu `<` ở `start` (viết bằng `length` byte); `None`: không phải, hay không có thẻ đóng.
    fn description(&mut self, text: &[u8], start: usize, length: usize) -> Step<Option<usize>> {
        let coded = length > 1;
        // Ký hiệu XML giữa hai thẻ là chữ hiện ra cho người xem, không phải nội dung của ảnh nào.
        let shown = coded && text[start] == b'&' && !self.tag;
        // Trong thẻ mà ngoài mọi dấu nháy: không phải XML.
        let stray = coded && self.tag && self.quote.is_none();
        let Some(kind) = describes(&name(text, start + length)).filter(|_| !shown && !stray) else {
            return Ok(None);
        };
        if coded && start >= self.limit {
            let stop = self.quote.unwrap_or(b'<');
            let left = text[start..].iter().position(|&byte| byte == stop);
            self.limit = left.map_or(text.len(), |left| start + left);
            self.unclosed[1] = Default::default();
        }
        let text = if coded { &text[..self.limit] } else { text };
        if self.unclosed[usize::from(coded)][kind] {
            return Ok(None);
        }
        let (mut previous, mut opened, mut closing) = (0, false, false);
        let mut at = start + length;
        while at < text.len() {
            let Some(work) = self.work.checked_sub(1) else {
                return refuse("it takes too long to read");
            };
            self.work = work;
            let (character, length) = unit(&text[at..]);
            at += length;
            match character {
                // Thẻ tự đóng, hay hết thẻ đóng.
                b'>' if closing || !opened && previous == b'/' => return Ok(Some(at)),
                b'>' => opened = true,
                b'<' if opened && !closing && (length > 1) == coded => {
                    let (slash, length) = unit(&text[at..]);
                    closing = slash == b'/' && describes(&name(text, at + length)) == Some(kind);
                }
                _ => {}
            }
            previous = character;
        }
        self.unclosed[usize::from(coded)][kind] = true;
        Ok(None)
    }
}

/// Chữ UTF-16: byte 0 xen kẽ, sau dấu thứ tự byte hay ngay từ dấu `<` đầu tiên.
fn is_wide(content: &[u8]) -> bool {
    let zeros = |first: usize| [0, 2, 4].iter().all(|at| content.get(first + at) == Some(&0));
    let starts = |start: &[u8]| content.starts_with(start);
    starts(b"\xFF\xFE") && zeros(3)
        || starts(b"\xFE\xFF") && zeros(2)
        || starts(b"<\0") && zeros(1)
        || starts(b"\0<") && zeros(0)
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
