//! SVG: ảnh bằng chữ. Bỏ `<metadata>`, khối RDF / XMP, chú thích và chỉ thị riêng của phần mềm vẽ; ảnh điểm nhúng bằng
//! `data:` được làm sạch như file của nó. Còn lại giữ nguyên từng byte.

use std::ops::Range;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use bytes::Bytes;

use super::plan::Plan;
use super::reader::{BLOCK_MAX, Reader, Step, refuse};

/// SVG nhúng SVG lồng nhau sâu nhất.
const NESTED_MAX: usize = 3;

/// Base64 có hay thiếu dấu `=` cuối.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

pub(crate) async fn plan(reader: &mut Reader, nested: usize) -> Step<Plan> {
    if nested > NESTED_MAX {
        return refuse("it holds pictures inside pictures");
    }
    if reader.size() > BLOCK_MAX as u64 {
        return refuse("it is too large");
    }
    reader.seek(0).await?;
    let source = reader.exact(reader.size()).await?;
    let mut plan = Plan::default();
    for kept in kept(&source)? {
        embedded(&source, kept, nested, &mut plan).await?;
    }
    Ok(plan)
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
        source[range.clone()].windows(name.len()).any(|window| window == name)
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
    for (offset, &byte) in source[start..].iter().enumerate() {
        match (quote, byte) {
            (Some(open), _) if byte == open => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'[') => brackets += 1,
            (None, b']') => brackets = brackets.saturating_sub(1),
            (None, b'>') if brackets == 0 => return Ok(start + offset + 1),
            _ => {}
        }
    }
    refuse("it is cut short")
}

/// Phần tử có tên này chỉ mô tả ảnh (`<metadata>`, `<rdf:RDF>`, `<x:xmpmeta>`).
fn describes(tag: &[u8]) -> bool {
    let end = tag.iter().position(|byte| byte.is_ascii_whitespace() || *byte == b'/');
    let name = &tag[..end.unwrap_or(tag.len())];
    let local = name.rsplit(|&byte| byte == b':').next().unwrap_or_default();
    [&b"metadata"[..], b"RDF", b"xmpmeta"].iter().any(|kind| local.eq_ignore_ascii_case(kind))
}

/// Thêm `source[range]` vào `plan`, thay ảnh nhúng bằng bản sạch của nó.
async fn embedded(source: &Bytes, range: Range<usize>, nested: usize, plan: &mut Plan) -> Step<()> {
    const DATA: &[u8] = b"data:";
    let mut from = range.start;
    let mut at = range.start;
    while let Some(offset) = source[at..range.end]
        .windows(DATA.len())
        .position(|window| window.eq_ignore_ascii_case(DATA))
    {
        let start = at + offset + DATA.len();
        let rest = &source[start..range.end];
        // Địa chỉ dài tới dấu đã mở nó: SVG nhúng dạng chữ thường chứa dấu nháy kia. Không rõ dấu mở thì tới dấu đầu tiên
        // không thể thuộc địa chỉ.
        let opened = (at + offset).checked_sub(1).map(|before| source[before]);
        let end = rest.iter().position(|&byte| match opened {
            Some(quote @ (b'"' | b'\'')) => byte == quote,
            Some(b'(') => byte == b')',
            _ => matches!(byte, b'"' | b'\'' | b'<' | b'>' | b')'),
        });
        let end = start + end.unwrap_or(rest.len());
        at = end;
        let Some(comma) = source[start..end].iter().position(|&byte| byte == b',') else {
            continue;
        };
        let kind = String::from_utf8_lossy(&source[start..start + comma]).to_ascii_lowercase();
        let body = start + comma + 1;
        let media = kind.split(';').next().unwrap_or_default().trim();
        if !media.starts_with("image/") && media != "application/octet-stream" {
            continue;
        }
        let encoded = kind.split(';').any(|part| part.trim() == "base64");
        let Some(content) = decoded(&source[body..end], encoded) else {
            return refuse("a picture inside it cannot be read");
        };
        let content = Bytes::from(content);
        let mut reader = Reader::memory(content.clone());
        // `Box::pin`: SVG nhúng SVG gọi lại chính hàm này; future đệ quy phải nằm sau con trỏ mới có cỡ xác định.
        let clean = Box::pin(super::plan_of(&mut reader, media, nested + 1)).await?;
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

/// Nội dung của một địa chỉ `data:`; `None`: không giải mã được.
fn decoded(text: &[u8], encoded: bool) -> Option<Vec<u8>> {
    // Xuống dòng viết bằng ký hiệu XML giữa chuỗi base64.
    let mut text = String::from_utf8(text.to_vec()).ok()?;
    for space in ["&#10;", "&#13;", "&#9;", "&#xA;", "&#xD;", "&#x9;", "&#xa;", "&#xd;"] {
        text = text.replace(space, " ");
    }
    if encoded && text.contains('&') {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, more)) = rest.split_first() {
        rest = more;
        if byte == b'%' {
            let digits = std::str::from_utf8(rest.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(digits, 16).ok()?);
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
