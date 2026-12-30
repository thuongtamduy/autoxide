//! SVG: ảnh bằng chữ. Bỏ `<metadata>`, khối RDF / XMP, chú thích và chỉ thị riêng của phần mềm vẽ; ảnh nằm
//! trong chữ của nó được làm sạch như file của nó (`embedded.rs`). Còn lại giữ nguyên từng byte.

use std::ops::Range;

use autoxide_kernel::error::Error;
use bytes::Bytes;
use tokio::sync::Semaphore;

use super::embedded;
use super::plan::Plan;
use super::reader::{Reader, Step, refuse};

/// SVG lớn nhất: cả file nằm trong bộ nhớ, thường lớn vì ảnh điểm nhúng bằng base64.
const SIZE_MAX: u64 = 20 * 1024 * 1024;
/// Số khoảng giữ lại tối đa của một SVG.
const KEPT_MAX: usize = 100_000;
/// Số SVG được dựng bản sạch cùng lúc: mỗi lần giữ cả file và bản giải mã của ảnh nhúng trong bộ nhớ.
static BUILDING: Semaphore = Semaphore::const_new(2);

pub(crate) async fn plan(reader: &mut Reader, nested: usize) -> Step<Plan> {
    if nested > 0 {
        let source = whole(reader).await?;
        return drawing(reader, &source, nested).await;
    }
    // `BUILDING` không bao giờ đóng nên `acquire` không lỗi.
    let turn = BUILDING.acquire().await.map_err(Error::internal)?;
    let source = whole(reader).await?;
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
        embedded::clean(reader, source, kept, nested, &mut plan).await?;
    }
    Ok(plan)
}

async fn whole(reader: &mut Reader) -> Step<Bytes> {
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
        _ => Markup::Open {
            hidden: embedded::describes(local(inner)).is_some(),
            closed: inner.last() == Some(&b'/'),
        },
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
