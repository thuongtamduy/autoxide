//! SVG: ảnh bằng chữ. Bỏ `<metadata>`, khối RDF / XMP, chú thích và chỉ thị riêng của phần mềm vẽ; ảnh điểm nhúng bằng
//! `data:` được làm sạch như file của nó. Còn lại giữ nguyên từng byte.

use std::ops::Range;

use autoxide_kernel::error::Error;
use base64::Engine as _;
use base64::alphabet;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use bytes::Bytes;
use tokio::sync::Semaphore;

use super::plan::Plan;
use super::reader::{Reader, Step, refuse};

/// SVG nhúng SVG lồng nhau sâu nhất.
const NESTED_MAX: usize = 3;
/// SVG lớn nhất: cả file nằm trong bộ nhớ, thường lớn vì ảnh điểm nhúng bằng base64.
const SIZE_MAX: u64 = 20 * 1024 * 1024;
/// Địa chỉ `data:` ngắn hơn chừng này byte không chứa nổi một ảnh kèm toạ độ: chữ mẫu trong tài liệu, địa chỉ rỗng.
const TOO_SHORT: usize = 64;
/// Số khoảng giữ lại tối đa của một SVG.
const KEPT_MAX: usize = 100_000;
/// Giá trị dài nhất của một `<!ENTITY>`: phần mềm vẽ chỉ dùng nó để viết tắt địa chỉ không gian tên.
const ENTITY_MAX: usize = 256;

/// Số SVG được dựng bản sạch cùng lúc: mỗi lần giữ cả file và bản giải mã của ảnh nhúng trong bộ nhớ.
static BUILDING: Semaphore = Semaphore::const_new(2);

/// Base64 có hay thiếu dấu `=` cuối.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

pub(crate) async fn plan(reader: &mut Reader, nested: usize) -> Step<Plan> {
    if nested > 0 {
        let source = whole(reader, nested).await?;
        return drawing(reader, &source, nested).await;
    }
    // `BUILDING` không bao giờ đóng nên `acquire` không lỗi.
    let turn = BUILDING.acquire().await.map_err(Error::internal)?;
    let source = whole(reader, nested).await?;
    // Từ đây chỉ còn tính toán trên bộ nhớ, có thể mất cả giây: chạy ở thread dành cho việc nặng, để thread phục vụ request
    // không phải chờ. `turn` đi theo: request bị cắt giữa chừng thì việc vẫn chạy tới hết, và vẫn tính là đang chạy.
    let mut inner = reader.inside(source.clone());
    let runtime = tokio::runtime::Handle::current();
    let work = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        let plan = runtime.block_on(drawing(&mut inner, &source, nested));
        (plan, inner)
    });
    let (plan, inner) = work.await.map_err(Error::internal)?;
    reader.resume(&inner);
    plan
}

async fn drawing(reader: &mut Reader, source: &Bytes, nested: usize) -> Step<Plan> {
    // UTF-16: trình duyệt đọc được mà các phép dò dưới đây thì không.
    if source.contains(&0) {
        return refuse("its text is not UTF-8");
    }
    let mut plan = Plan::default();
    for kept in kept(source)? {
        embedded(reader, source, kept, nested, &mut plan).await?;
    }
    Ok(plan)
}

/// Chữ khác (HTML, CSS) nhúng trong SVG: chỉ làm sạch ảnh nhúng trong nó.
async fn text(reader: &mut Reader, nested: usize) -> Step<Plan> {
    let source = whole(reader, nested).await?;
    let mut plan = Plan::default();
    embedded(reader, &source, 0..source.len(), nested, &mut plan).await?;
    Ok(plan)
}

async fn whole(reader: &mut Reader, nested: usize) -> Step<Bytes> {
    if nested > NESTED_MAX {
        return refuse("it holds pictures inside pictures");
    }
    if reader.size() > SIZE_MAX {
        return refuse("an SVG image can be at most 20 MiB");
    }
    reader.seek(0).await?;
    reader.block(reader.size(), SIZE_MAX).await
}

/// Nội dung mở đầu bằng `head` là SVG: phần tử đầu tiên, sau khai báo XML, chú thích và `<!DOCTYPE>`, tên `svg`. `None`: `head`
/// hết trước khi thấy phần tử đó.
pub(crate) fn is_svg(head: &[u8]) -> Option<bool> {
    if [&b"\xFF\xFE"[..], b"\xFE\xFF", b"<\0", b"\0<"].iter().any(|start| head.starts_with(start)) {
        // UTF-16: chữ cái la-tinh kèm một byte 0.
        let text: Vec<u8> =
            head.iter().copied().filter(|byte| !matches!(byte, 0 | 0xFE | 0xFF)).collect();
        return is_svg(&text);
    }
    let mut at = if head.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    loop {
        while head.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        match head.get(at) {
            Some(b'<') => {}
            Some(_) => return Some(false),
            None => return None,
        }
        match markup(head, at) {
            Ok((Markup::Open { .. }, end)) => return Some(local(&head[at + 1..end - 1]) == b"svg"),
            Ok((Markup::Close, _)) => return Some(false),
            Ok((_, end)) => at = end,
            Err(_) => {
                let rest = &head[at + 1..];
                if at == 0 && rest.starts_with(b"?") && !rest.starts_with(b"?xml") {
                    // `<?php`…
                    return Some(false);
                }
                let unknown =
                    matches!(rest.first(), None | Some(b'!' | b'?')) || local(rest) == b"svg";
                return if unknown { None } else { Some(false) };
            }
        }
    }
}

/// Vị trí ngay sau `end`, tìm từ `from`.
fn after(source: &[u8], from: usize, end: &[u8]) -> Step<usize> {
    let rest = source.get(from..).unwrap_or_default();
    match rest.windows(end.len()).position(|window| window == end) {
        Some(at) => Ok(from + at + end.len()),
        None => refuse("it is cut short"),
    }
}

/// Một mẩu cú pháp XML bắt đầu bằng `<`.
enum Markup {
    /// Chú thích, chỉ thị của phần mềm vẽ.
    Noise,
    /// CDATA, `<!DOCTYPE>`, khai báo XML.
    Other,
    Open {
        hidden: bool,
        closed: bool,
    },
    Close,
}

/// Mẩu ở `start` và vị trí ngay sau nó.
fn markup(source: &[u8], start: usize) -> Step<(Markup, usize)> {
    let tag = &source[start..];
    if tag.starts_with(b"<!--") {
        return Ok((Markup::Noise, after(source, start + 4, b"-->")?));
    }
    if tag.starts_with(b"<![CDATA[") {
        return Ok((Markup::Other, after(source, start, b"]]>")?));
    }
    if tag.starts_with(b"<?") {
        let declared = tag.starts_with(b"<?xml ") || tag.starts_with(b"<?xml-stylesheet");
        let kind = if declared { Markup::Other } else { Markup::Noise };
        return Ok((kind, after(source, start, b"?>")?));
    }
    let end = closing(source, start)?;
    let inner = &source[start + 1..end - 1];
    let kind = match inner.first() {
        Some(b'!') => Markup::Other,
        Some(b'/') => Markup::Close,
        _ => Markup::Open { hidden: describes(inner), closed: inner.last() == Some(&b'/') },
    };
    Ok((kind, end))
}

/// Phần giữ lại của `source`, theo thứ tự.
fn kept(source: &[u8]) -> Step<Vec<Range<usize>>> {
    let mut kept = Vec::new();
    let (mut from, mut at) = (0, 0);
    // Độ sâu bên trong phần tử đang bị bỏ; 0: không bỏ gì.
    let mut dropping = 0usize;
    while let Some(offset) = source[at..].iter().position(|&byte| byte == b'<') {
        let start = at + offset;
        let (kind, end) = markup(source, start)?;
        at = end;
        if dropping > 0 {
            match kind {
                Markup::Open { closed: false, .. } => dropping += 1,
                Markup::Close => dropping -= 1,
                _ => {}
            }
            if dropping == 0 {
                from = end;
            }
            continue;
        }
        if source[start..end].starts_with(b"<!DOCTYPE") {
            entities(&source[start..end])?;
        }
        let closed = match kind {
            Markup::Noise => true,
            Markup::Open { hidden: true, closed } => closed,
            _ => continue,
        };
        if kept.len() >= KEPT_MAX {
            return refuse("it is made of too many fragments");
        }
        kept.push(from..start);
        from = end;
        dropping = usize::from(!closed);
    }
    if dropping > 0 {
        return refuse("it is cut short");
    }
    kept.push(from..source.len());
    Ok(kept)
}

/// Giữ `source[range]`. Toạ độ viết ngoài phần mô tả: không phần mềm vẽ nào làm vậy, không đoán.
fn keep(plan: &mut Plan, source: &[u8], range: Range<usize>) -> Step<()> {
    let named = |name: &[u8]| {
        source[range.clone()].windows(name.len()).any(|window| window.eq_ignore_ascii_case(name))
    };
    if named(b"GPSLatitude") || named(b"GPSLongitude") {
        return refuse("it names a location outside its metadata");
    }
    plan.keep(range.start as u64..range.end as u64)
}

/// Từ chối `<!DOCTYPE>` khai chữ viết tắt (`<!ENTITY>`) chứa được nhiều hơn một địa chỉ ngắn: nội dung thật của ảnh nằm ở đó thì
/// các phép dò ở đây không thấy. Mỗi byte chỉ được xem một lần: mọi phép dò dừng ở dấu `<` hay ở cuối giá trị vừa đọc.
fn entities(doctype: &[u8]) -> Step<()> {
    let mut rest = doctype;
    while let Some(at) = rest.windows(8).position(|text| text == b"<!ENTITY") {
        rest = &rest[at + 8..];
        let open = rest.iter().position(|byte| matches!(byte, b'"' | b'\'' | b'<'));
        let Some(open) = open.filter(|&open| rest[open] != b'<') else {
            return refuse("its structure is damaged");
        };
        let quote = rest[open];
        rest = &rest[open + 1..];
        let end = rest.iter().position(|&byte| byte == quote).unwrap_or(rest.len());
        let value = &rest[..end];
        let plain = !value.iter().any(|byte| matches!(byte, b'<' | b'&' | b'%'));
        if !plain || value.len() > ENTITY_MAX || address(value, 0..value.len()).is_some() {
            return refuse("it declares entities that hold more than a name");
        }
        rest = &rest[end..];
    }
    Ok(())
}

/// Vị trí ngay sau dấu `>` đóng thẻ mở ở `start`, không kể `>` trong dấu nháy hay trong phần khai của `<!DOCTYPE [ … ]>`.
fn closing(source: &[u8], start: usize) -> Step<usize> {
    let mut quote = None;
    let mut brackets = 0usize;
    let mut at = start;
    while let Some(&byte) = source.get(at) {
        match (quote, byte) {
            (Some(open), _) if byte == open => quote = None,
            (Some(_), _) => {}
            // Chú thích trong phần khai: dấu nháy ở đó chỉ là chữ.
            (None, b'<') if brackets > 0 && source[at..].starts_with(b"<!--") => {
                at = after(source, at + 4, b"-->")?;
                continue;
            }
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'[') => brackets += 1,
            (None, b']') => brackets = brackets.saturating_sub(1),
            (None, b'>') if brackets == 0 => return Ok(at + 1),
            _ => {}
        }
        at += 1;
    }
    refuse("it is cut short")
}

/// Tên phần tử của thẻ mở `tag`, bỏ tiền tố không gian tên.
fn local(tag: &[u8]) -> &[u8] {
    let end = tag.iter().position(|byte| byte.is_ascii_whitespace() || *byte == b'/');
    let name = &tag[..end.unwrap_or(tag.len())];
    name.rsplit(|&byte| byte == b':').next().unwrap_or_default()
}

/// Phần tử có tên này chỉ mô tả ảnh (`<metadata>`, `<rdf:RDF>`, `<x:xmpmeta>`).
fn describes(tag: &[u8]) -> bool {
    let local = local(tag);
    [&b"metadata"[..], b"RDF", b"xmpmeta"].iter().any(|kind| local.eq_ignore_ascii_case(kind))
}

/// Thêm `source[range]` vào `plan`, thay ảnh nhúng bằng bản sạch của nó. Nhãn loại của địa chỉ `data:` do người viết file đặt
/// (và trình duyệt cũng không tin nó): loại thật đọc từ nội dung. Đủ dài để chứa ảnh mà không đọc được thì từ chối.
async fn embedded(
    outer: &mut Reader,
    source: &Bytes,
    range: Range<usize>,
    nested: usize,
    plan: &mut Plan,
) -> Step<()> {
    let mut from = range.start;
    let mut at = range.start;
    while let Some(Address { start, body, escaped }) = address(source, at..range.end) {
        // Không lấy ra được gì thì tìm tiếp ngay sau dấu hai chấm này: chữ viết thẳng có thể chứa địa chỉ khác.
        at = body;
        // Địa chỉ dài tới dấu đã mở nó: SVG nhúng dạng chữ thường chứa dấu nháy kia.
        let end = body + ending(&source[range.start..start], &source[body..range.end]);
        // Trừ ngân sách theo quãng vừa dò: file đầy chữ `data:` không dấu đóng thì mỗi lần dò tới tận cuối file.
        outer.spend(PASSES * (end - body) as u64).await?;
        // Câu chữ nhắc tới `data:…;base64,` thì không có chuỗi base64 dài nào.
        let long = longest_run(&source[body..end]) >= TOO_SHORT;
        let head = &source[body..end.min(body + LABEL_MAX)];
        let comma = head.iter().position(|&byte| byte == b',').filter(|_| !escaped);
        let mut label = plain(&head[..comma.unwrap_or(head.len())]).to_ascii_lowercase();
        // Trình duyệt bỏ mọi chỗ ngắt dòng trong địa chỉ.
        label.retain(|byte| !matches!(byte, b'\t' | b'\n' | b'\r'));
        let label = String::from_utf8_lossy(&label);
        let Some(comma) = comma else {
            // Dấu phẩy, hay chính chữ `data:`, viết bằng mã phần trăm hay mã của CSS.
            if long && label.trim_start().starts_with("image") {
                return refuse("a picture inside it cannot be read");
            }
            continue;
        };
        let body = body + comma + 1;
        let whole = &source[body..end];
        let media = label.split(';').next().unwrap_or_default().trim();
        let drawn = media == "image/svg+xml";
        let raster = media.starts_with("image/") && !drawn;
        let mut length = fragment(whole, drawn);
        let mut content = None;
        if !label.split(';').any(|part| part.trim() == "base64") {
            content = decoded(&whole[..length], false).filter(|content| {
                // Vài phần mềm (draw.io) viết base64 mà không ghi `;base64`. Chữ của SVG thì luôn có dấu `<`.
                let written = content.iter().take(LABEL_MAX).any(|&byte| byte == b'<');
                if drawn { written } else { !raster || super::is_image(content) }
            });
        }
        let encoded = content.is_none();
        if encoded {
            length = base64_length(whole);
            content = decoded(&whole[..length], true);
            // Chữ viết tắt riêng của file nằm ngay trong địa chỉ: phần còn lại của ảnh ở chỗ khác.
            let rest = &source[body + length..range.end];
            if long && content.is_none() || rest.first() == Some(&b'&') && reference(rest).is_none()
            {
                return refuse("a picture inside it cannot be read");
            }
        }
        let Some(content) = content else { continue };
        let content = Bytes::from(content);
        let mut reader = outer.inside(content.clone());
        // `Box::pin`: SVG nhúng SVG gọi lại chính hàm này; future đệ quy phải nằm sau con trỏ mới có cỡ xác định.
        let clean = if super::is_image(&content) {
            Box::pin(super::plan_of(&mut reader, "image/*", nested + 1)).await?
        } else if is_svg(&content) == Some(true) || drawn && content.contains(&b'<') {
            Some(Box::pin(self::plan(&mut reader, nested + 1)).await?)
        } else if raster && long && content.len() >= TOO_SHORT {
            return refuse("a picture inside it is of a type that is not supported");
        } else if encoded && !content.contains(&0) {
            // HTML, CSS ở bảng mã nào cũng được. Font và thứ nhị phân khác luôn có byte 0.
            Some(Box::pin(text(&mut reader, nested + 1)).await?)
        } else if encoded {
            None
        } else {
            continue;
        };
        outer.resume(&reader);
        at = body + length;
        let Some(clean) = clean.filter(|clean| !clean.is_whole(content.len() as u64)) else {
            continue;
        };
        keep(plan, source, from..body)?;
        let clean = clean.apply(&content);
        plan.insert(if encoded { STANDARD.encode(clean) } else { percent(&clean)? })?;
        from = body + length;
    }
    keep(plan, source, from..range.end)
}

/// Số lần nội dung của một địa chỉ được đi qua: tìm chỗ hết, giải ký hiệu, giải mã.
const PASSES: u64 = 4;
/// Phần trước dấu phẩy của một địa chỉ `data:` dài nhất được xem.
const LABEL_MAX: usize = 4096;

/// Số chỗ ngắt dòng được bỏ qua trong chính chữ `data:`. Không có trần thì mã `\d` của CSS, vừa là ngắt dòng vừa chứa chữ `d`,
/// bắt đọc lại phần sau nó từ mỗi chữ.
const BREAKS_MAX: usize = 16;

/// Một địa chỉ `data:`.
struct Address {
    /// Chỗ của chữ `d`.
    start: usize,
    /// Ngay sau dấu hai chấm.
    body: usize,
    /// Có chữ viết bằng mã phần trăm hay mã của CSS: phần sau nó cũng có thể được viết như vậy.
    escaped: bool,
}

/// Địa chỉ `data:` kế tiếp trong `range`, viết thẳng hay bằng ký hiệu, có thể bị ngắt dòng ở giữa (trình duyệt bỏ qua chỗ ngắt).
fn address(source: &[u8], range: Range<usize>) -> Option<Address> {
    let text = &source[..range.end];
    range.clone().filter(|&at| matches!(text[at], b'd' | b'D' | b'&' | b'\\' | b'%')).find_map(
        |start| {
            let (mut body, mut escaped, mut breaks) = (start, false, 0);
            for expected in *b"data:" {
                loop {
                    let (character, length) = character(&text[body..])?;
                    let odd = matches!(text[body], b'\\' | b'%');
                    if character.eq_ignore_ascii_case(&char::from(expected)) {
                        body += length;
                        escaped |= odd;
                        break;
                    }
                    breaks += 1;
                    let skipped = matches!(character, '\t' | '\n' | '\r') && breaks <= BREAKS_MAX;
                    if body == start || !skipped {
                        return None;
                    }
                    body += length;
                }
            }
            Some(Address { start, body, escaped })
        },
    )
}

/// Ký tự ở đầu `text` và số byte viết ra nó: viết thẳng (chỉ ASCII), bằng ký hiệu XML, mã phần trăm, hay mã của CSS (`\64 `).
fn character(text: &[u8]) -> Option<(char, usize)> {
    let hex = |digits: &[u8]| {
        std::str::from_utf8(digits).ok().and_then(|digits| u32::from_str_radix(digits, 16).ok())
    };
    match *text.first()? {
        b'&' => reference(text),
        b'%' => Some((char::from_u32(hex(text.get(1..3)?)?)?, 3)),
        b'\\' => {
            let digits =
                text[1..].iter().take(6).take_while(|byte| byte.is_ascii_hexdigit()).count();
            let end = 1 + digits;
            let space = usize::from(text.get(end).is_some_and(u8::is_ascii_whitespace));
            Some((char::from_u32(hex(&text[1..end])?)?, end + space))
        }
        byte => byte.is_ascii().then_some((char::from(byte), 1)),
    }
}

/// Ký hiệu XML ở đầu `text` (`&#58;`, `&#x3a;`, `&amp;`) và độ dài của nó; `None`: không phải ký hiệu biết trước.
fn reference(text: &[u8]) -> Option<(char, usize)> {
    /// Dài nhất kể cả số 0 thừa ở đầu.
    const LONGEST: usize = 32;
    let end = text.iter().take(LONGEST).position(|&byte| byte == b';')?;
    let name = std::str::from_utf8(text.get(1..end)?).ok()?;
    let character = match name.strip_prefix('#') {
        Some(number) => {
            let code = match number.strip_prefix(['x', 'X']) {
                Some(digits) => u32::from_str_radix(digits, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?)?
        }
        // Năm ký hiệu của XML, và vài ký hiệu của HTML cho dấu câu trong địa chỉ.
        None => match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "colon" => ':',
            "semi" => ';',
            "comma" => ',',
            "sol" => '/',
            "plus" => '+',
            "equals" => '=',
            "num" => '#',
            "Tab" => '\t',
            "NewLine" => '\n',
            _ => return None,
        },
    };
    Some((character, end + 1))
}

/// Độ dài của địa chỉ ở đầu `rest`, theo dấu đứng ngay trước nó (cuối `before`). Không rõ dấu mở thì tới dấu đầu tiên không thể
/// thuộc địa chỉ.
fn ending(before: &[u8], rest: &[u8]) -> usize {
    const ENTITIES: [&[u8]; 6] = [b"&quot;", b"&apos;", b"&#34;", b"&#39;", b"&#x22;", b"&#x27;"];
    let until = |stop: &dyn Fn(u8) -> bool| rest.iter().position(|&byte| stop(byte));
    let any = || until(&|byte| matches!(byte, b'"' | b'\'' | b'<' | b'>' | b')'));
    let end = match before.last() {
        Some(&quote @ (b'"' | b'\'')) => until(&|byte| byte == quote),
        Some(b'(') => until(&|byte| byte == b')'),
        Some(b';') => match ENTITIES.iter().find(|entity| before.ends_with(entity)) {
            Some(entity) => rest.windows(entity.len()).position(|text| text == *entity),
            None => any(),
        },
        _ => any(),
    };
    end.unwrap_or(rest.len())
}

/// Độ dài phần base64 ở đầu `text`: tới dấu `;`, `#` hay ký hiệu XML của thứ khác chữ base64 (xuống dòng viết là `&#10;`).
fn base64_length(text: &[u8]) -> usize {
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        at += match byte {
            b'&' => match reference(&text[at..]) {
                Some((character, length))
                    if !matches!(character, '"' | '\'' | '<' | '>' | '&' | ';' | '#') =>
                {
                    length
                }
                _ => return at,
            },
            b';' | b'#' => return at,
            _ => 1,
        };
    }
    text.len()
}

/// Độ dài của địa chỉ viết thẳng `text`, không kể đuôi `#…` đứng sau thẻ đóng cuối cùng của một SVG. Dấu `#` ở chỗ khác là màu
/// viết không đúng chuẩn mà trình duyệt vẫn nhận.
fn fragment(text: &[u8], drawn: bool) -> usize {
    let Some(at) = text.iter().rposition(|&byte| byte == b'#').filter(|_| drawn) else {
        return text.len();
    };
    let closed = [&b">"[..], b"%3E", b"%3e", b"&gt;"].iter().any(|end| text[..at].ends_with(end));
    if closed { at } else { text.len() }
}

/// Chuỗi chữ base64 liền nhau dài nhất trong `text`.
fn longest_run(text: &[u8]) -> usize {
    let runs = text.split(|&byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')));
    runs.map(<[u8]>::len).max().unwrap_or_default()
}

/// `text` sau khi giải ký hiệu XML.
fn plain(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        match (byte == b'&').then(|| reference(&text[at..])).flatten() {
            Some((character, length)) => {
                out.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
                at += length;
            }
            None => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

/// Nội dung của một địa chỉ `data:`; `None`: không giải mã được.
fn decoded(text: &[u8], encoded: bool) -> Option<Vec<u8>> {
    let text = plain(text);
    let mut bytes = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        let value = if byte == b'%' { character(&text[at..]) } else { None };
        // Mã phần trăm hai chữ số: luôn vừa một byte.
        let value =
            value.and_then(|(value, length)| Some((u8::try_from(u32::from(value)).ok()?, length)));
        let (value, length) = value.unwrap_or((byte, 1));
        if !(encoded && value.is_ascii_whitespace()) {
            bytes.push(value);
        }
        at += length;
    }
    if encoded { LENIENT.decode(bytes).ok() } else { Some(bytes) }
}

/// Mã hoá phần trăm mọi byte có thể mang nghĩa khác ở chỗ địa chỉ được viết ra.
fn percent(bytes: &[u8]) -> Step<String> {
    use std::fmt::Write as _;
    let bare = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~/:=,?@+!$*".contains(&byte);
    let escaped = bytes.iter().filter(|&&byte| !bare(byte)).count();
    // Kiểm trước khi viết: bản mã hoá dài gấp ba, và ảnh lồng nhau nhân lên.
    if (bytes.len() + 2 * escaped) as u64 > SIZE_MAX {
        return refuse("a picture inside it is too large");
    }
    let mut out = String::with_capacity(bytes.len() + 2 * escaped);
    for &byte in bytes {
        if bare(byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    Ok(out)
}
