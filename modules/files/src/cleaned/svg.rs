//! SVG: ảnh bằng chữ. Bỏ `<metadata>`, khối RDF / XMP, chú thích và chỉ thị riêng của phần mềm vẽ; ảnh điểm nhúng bằng
//! `data:` được làm sạch như file của nó. Còn lại giữ nguyên từng byte.

use std::ops::Range;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use bytes::Bytes;

use super::plan::Plan;
use super::reader::{Reader, Step, refuse};

/// SVG nhúng SVG lồng nhau sâu nhất.
const NESTED_MAX: usize = 3;
/// SVG lớn nhất: cả file nằm trong bộ nhớ, thường lớn vì ảnh điểm nhúng bằng base64.
const SIZE_MAX: u64 = 20 * 1024 * 1024;
/// Địa chỉ `data:` ngắn hơn chừng này byte không chứa nổi một ảnh kèm toạ độ: chữ mẫu trong tài liệu, địa chỉ rỗng.
const TOO_SHORT: usize = 64;

/// Base64 có hay thiếu dấu `=` cuối.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

pub(crate) async fn plan(reader: &mut Reader, nested: usize) -> Step<Plan> {
    let source = whole(reader, nested).await?;
    let mut plan = Plan::default();
    for kept in kept(&source)? {
        embedded(reader, &source, kept, nested, &mut plan).await?;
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

/// Nội dung mở đầu bằng `head` là SVG: phần tử đầu tiên, sau khai báo XML, chú thích và `<!DOCTYPE>`, tên `svg`.
pub(crate) fn is_svg(head: &[u8]) -> bool {
    let mut at = if head.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    loop {
        while head.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if head.get(at) != Some(&b'<') {
            return false;
        }
        match markup(head, at) {
            Ok((Markup::Open { .. }, end)) => return local(&head[at + 1..end - 1]) == b"svg",
            Ok((Markup::Close, _)) | Err(_) => return false,
            Ok((_, end)) => at = end,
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
        let closed = match kind {
            Markup::Noise => true,
            Markup::Open { hidden: true, closed } => closed,
            _ => continue,
        };
        kept.push(from..start);
        from = end;
        dropping = usize::from(!closed);
    }
    if dropping > 0 {
        return refuse("it is cut short");
    }
    kept.push(from..source.len());
    // Toạ độ viết ngoài các chỗ trên: không phần mềm vẽ nào làm vậy, không đoán.
    let named = |range: &Range<usize>, name: &[u8]| {
        source[range.clone()].windows(name.len()).any(|window| window.eq_ignore_ascii_case(name))
    };
    if kept.iter().any(|range| named(range, b"GPSLatitude") || named(range, b"GPSLongitude")) {
        return refuse("it names a location outside its metadata");
    }
    Ok(kept)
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
/// (và trình duyệt cũng không tin nó): loại thật đọc từ nội dung.
async fn embedded(
    outer: &mut Reader,
    source: &Bytes,
    range: Range<usize>,
    nested: usize,
    plan: &mut Plan,
) -> Step<()> {
    let mut from = range.start;
    let mut at = range.start;
    while let Some((start, body)) = address(source, at..range.end) {
        at = start;
        // Địa chỉ dài tới dấu đã mở nó: SVG nhúng dạng chữ thường chứa dấu nháy kia.
        let end = body + ending(&source[range.start..start - 4], &source[body..range.end]);
        // Trừ ngân sách theo quãng vừa dò: file đầy chữ `data:` không dấu đóng thì mỗi lần dò tới tận cuối file.
        outer.spend((end - body) as u64).await?;
        let Some(comma) = source[body..end].iter().position(|&byte| byte == b',') else {
            continue;
        };
        let label = plain(&source[body..body + comma]).to_ascii_lowercase();
        let body = body + comma + 1;
        let media = label.split(';').next().unwrap_or_default().trim().to_owned();
        let raster = media.starts_with("image/") && media != "image/svg+xml";
        let mut encoded = label.split(';').any(|part| part.trim() == "base64");
        let mut content = if encoded { None } else { decoded(&source[body..end], false) };
        // Vài phần mềm (draw.io) viết base64 mà không ghi `;base64`.
        encoded |= raster && !content.as_deref().is_some_and(super::is_image);
        let end = if encoded { body + base64_length(&source[body..end]) } else { end };
        if encoded {
            content = decoded(&source[body..end], true);
        }
        let Some(content) = content else {
            if raster && end - body >= TOO_SHORT {
                return refuse("a picture inside it cannot be read");
            }
            continue;
        };
        at = end;
        let content = Bytes::from(content);
        let mut reader = outer.inside(content.clone());
        // `Box::pin`: SVG nhúng SVG gọi lại chính hàm này; future đệ quy phải nằm sau con trỏ mới có cỡ xác định.
        let clean = if super::is_image(&content) {
            Box::pin(super::plan_of(&mut reader, "image/*", nested + 1)).await?
        } else if is_svg(&content) || media == "image/svg+xml" && !content.is_empty() {
            Some(Box::pin(self::plan(&mut reader, nested + 1)).await?)
        } else if raster && content.len() >= TOO_SHORT {
            return refuse("a picture inside it is of a type that is not supported");
        } else if std::str::from_utf8(&content).is_ok() {
            Some(Box::pin(text(&mut reader, nested + 1)).await?)
        } else {
            None
        };
        outer.resume(&reader);
        let Some(clean) = clean.filter(|clean| !clean.is_whole(content.len() as u64)) else {
            continue;
        };
        plan.keep(from as u64..body as u64)?;
        let clean = clean.apply(&content);
        plan.insert(if encoded { STANDARD.encode(clean) } else { percent(&clean) })?;
        from = end;
    }
    plan.keep(from as u64..range.end as u64)
}

/// Địa chỉ `data:` kế tiếp trong `range`: vị trí ngay sau chữ `data`, và ngay sau dấu hai chấm (viết thẳng hay bằng ký hiệu XML).
fn address(source: &[u8], range: Range<usize>) -> Option<(usize, usize)> {
    let mut at = range.start;
    loop {
        let found =
            source[at..range.end].windows(4).position(|text| text.eq_ignore_ascii_case(b"data"));
        let start = at + found? + 4;
        let rest = &source[start..range.end];
        for colon in [&b":"[..], b"&#58;", b"&#x3a;", b"&colon;"] {
            if rest.get(..colon.len()).is_some_and(|text| text.eq_ignore_ascii_case(colon)) {
                return Some((start, start + colon.len()));
            }
        }
        at = start;
    }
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

/// Độ dài phần base64 ở đầu `text`: dấu `;` ngoài ký hiệu XML dạng số (xuống dòng viết là `&#10;`) là hết.
fn base64_length(text: &[u8]) -> usize {
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        match byte {
            b'&' if text.get(at + 1) == Some(&b'#') => {
                match text[at..].iter().take(8).position(|&byte| byte == b';') {
                    Some(end) => at += end,
                    None => return at,
                }
            }
            b'&' | b';' => return at,
            _ => {}
        }
        at += 1;
    }
    text.len()
}

/// `text` sau khi giải ký hiệu XML của dấu câu và khoảng trắng.
fn plain(text: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(text).into_owned();
    if text.contains('&') {
        for (entity, character) in [
            ("&#10;", " "),
            ("&#13;", " "),
            ("&#9;", " "),
            ("&#xA;", " "),
            ("&#xD;", " "),
            ("&#x9;", " "),
            ("&#xa;", " "),
            ("&#xd;", " "),
            ("&#47;", "/"),
            ("&#x2F;", "/"),
            ("&#x2f;", "/"),
            ("&#43;", "+"),
            ("&#x2B;", "+"),
            ("&#x2b;", "+"),
            ("&#61;", "="),
            ("&#x3D;", "="),
            ("&#x3d;", "="),
            ("&#59;", ";"),
            ("&#x3B;", ";"),
            ("&#x3b;", ";"),
            ("&quot;", "\""),
            ("&apos;", "'"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&amp;", "&"),
        ] {
            text = text.replace(entity, character);
        }
    }
    text
}

/// Nội dung của một địa chỉ `data:`; `None`: không giải mã được.
fn decoded(text: &[u8], encoded: bool) -> Option<Vec<u8>> {
    let text = plain(text);
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, more)) = rest.split_first() {
        rest = more;
        let digits = (byte == b'%').then(|| rest.get(..2)).flatten();
        let digits = digits.and_then(|digits| std::str::from_utf8(digits).ok());
        if let Some(value) = digits.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            bytes.push(value);
            rest = &rest[2..];
        } else if !(encoded && byte.is_ascii_whitespace()) {
            bytes.push(byte);
        }
    }
    if encoded { LENIENT.decode(bytes).ok() } else { Some(bytes) }
}

/// Mã hoá phần trăm mọi byte không phải chữ hay số.
fn percent(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, &byte| {
        if byte.is_ascii_alphanumeric() {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
        out
    })
}
