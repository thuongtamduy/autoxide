//! Ảnh dựng trong test mang toạ độ giả ở mọi chỗ metadata nằm được; bản sạch không còn byte nào của toạ độ, vẫn mở được,
//! giữ hướng xoay và hồ sơ màu.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::TryStreamExt as _;
use image::{ImageBuffer, ImageFormat, Rgb};

use super::reader::{Reader, Stop};
use super::{Plan, exif, plan_of};
use crate::variants::render::tests::{animated_gif, png as plain_png, turned_jpeg};

/// Chữ đứng ở mọi chỗ metadata của ảnh test.
pub(crate) const SECRET: &[u8] = b"SECRET-PLACE";
/// Vĩ độ giả (độ, phút, giây dạng phân số) trong khối EXIF big-endian.
const LATITUDE: [u8; 24] =
    [0, 0, 0, 12, 0, 0, 0, 1, 0, 0, 0, 34, 0, 0, 0, 1, 0, 0, 0x16, 0x2E, 0, 0, 0, 100];

/// Khối EXIF: hướng xoay, chú thích, thư mục GPS và ảnh thu nhỏ nhúng.
pub(crate) fn exif_block(orientation: u8) -> Vec<u8> {
    let mut block = b"MM\0*\0\0\0\x08".to_vec();
    let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
        let mut entry = tag.to_be_bytes().to_vec();
        entry.extend(kind.to_be_bytes());
        entry.extend(count.to_be_bytes());
        entry.extend(value);
        entry
    };
    // Thư mục chính ở 8 (3 mục, 42 byte), chữ ở 50, thư mục GPS ở 62 (2 mục, 30 byte), vĩ độ ở 92.
    block.extend(3u16.to_be_bytes());
    block.extend(entry(0x010E, 2, SECRET.len() as u32, 50u32.to_be_bytes()));
    block.extend(entry(0x0112, 3, 1, [0, orientation, 0, 0]));
    block.extend(entry(0x8825, 4, 1, 62u32.to_be_bytes()));
    block.extend([0; 4]);
    block.extend(SECRET);
    block.extend(2u16.to_be_bytes());
    block.extend(entry(1, 2, 2, *b"N\0\0\0"));
    block.extend(entry(2, 5, 3, 92u32.to_be_bytes()));
    block.extend([0; 4]);
    block.extend(LATITUDE);
    block.extend(SECRET);
    block
}

fn xmp() -> Vec<u8> {
    [b"<x:xmpmeta><rdf:RDF exif:GPSLatitude=\"12,34N\">", SECRET, b"</rdf:RDF></x:xmpmeta>"]
        .concat()
}

pub(crate) fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut segment = vec![0xFF, marker];
    segment.extend(u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    segment.extend(payload);
    segment
}

/// JPEG mang toạ độ ở EXIF, XMP, IPTC, chú thích, đoạn hãng máy, và sau dấu kết thúc.
pub(crate) fn jpeg(orientation: u8) -> Vec<u8> {
    let plain = turned_jpeg(48, 32, 1);
    // Bỏ khối EXIF của ảnh mẫu: `turned_jpeg` đặt nó ngay sau SOI.
    let length = usize::from(u16::from_be_bytes([plain[4], plain[5]]));
    let rest = &plain[4 + length..];
    let mut bytes = plain[..2].to_vec();
    bytes.extend(segment(0xE1, &[b"Exif\0\0", &exif_block(orientation)[..]].concat()));
    bytes.extend(segment(0xE1, &[b"http://ns.adobe.com/xap/1.0/\0", &xmp()[..]].concat()));
    bytes.extend(segment(0xE2, b"ICC_PROFILE\0\x01\x01colour"));
    bytes.extend(segment(0xE2, &[b"MPF\0", SECRET].concat()));
    bytes.extend(segment(0xED, &[b"Photoshop 3.0\0", SECRET].concat()));
    bytes.extend(segment(0xFE, SECRET));
    bytes.extend(rest);
    bytes.extend(SECRET);
    bytes.extend(jpeg_tail());
    bytes
}

fn jpeg_tail() -> Vec<u8> {
    [&b"\xFF\xD8"[..], &segment(0xE1, &exif_block(1)), b"\xFF\xD9"].concat()
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    super::png::chunk(kind, data)
}

pub(crate) fn png(orientation: u8) -> Vec<u8> {
    let plain = plain_png(20, 10, false);
    let (head, rest) = plain.split_at(33);
    let mut bytes = head.to_vec();
    bytes.extend(png_chunk(b"iCCP", b"colour\0\0profile"));
    bytes.extend(png_chunk(b"eXIf", &exif_block(orientation)));
    bytes.extend(png_chunk(b"tEXt", &[b"Comment\0", SECRET].concat()));
    bytes.extend(png_chunk(b"iTXt", &[b"XML:com.adobe.xmp\0\0\0\0\0", &xmp()[..]].concat()));
    bytes.extend(rest);
    bytes.extend(SECRET);
    bytes
}

fn riff_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = kind.to_vec();
    chunk.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
    chunk.extend(data);
    chunk.resize(chunk.len() + data.len() % 2, 0);
    chunk
}

pub(crate) fn webp(orientation: u8) -> Vec<u8> {
    let mut plain = Vec::new();
    ImageBuffer::from_fn(20, 10, |x, y| Rgb([x as u8, y as u8, 7]))
        .write_to(&mut std::io::Cursor::new(&mut plain), ImageFormat::WebP)
        .unwrap();
    let mut body = b"WEBP".to_vec();
    body.extend(riff_chunk(b"VP8X", &[0x0C, 0, 0, 0, 19, 0, 0, 9, 0, 0]));
    body.extend(&plain[12..]);
    body.extend(riff_chunk(b"EXIF", &exif_block(orientation)));
    body.extend(riff_chunk(b"XMP ", &xmp()));
    body.extend(riff_chunk(b"PRIV", SECRET));
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
    bytes.extend(body);
    bytes.extend(SECRET);
    bytes
}

fn gif() -> Vec<u8> {
    let plain = animated_gif(12, 8);
    let start = 13 + if plain[10] & 0x80 == 0 { 0 } else { 3 << ((plain[10] & 7) + 1) };
    let mut bytes = plain[..start].to_vec();
    bytes.extend([0x21, 0xFE, SECRET.len() as u8]);
    bytes.extend(SECRET);
    bytes.push(0);
    bytes.extend(b"\x21\xFF\x0BXMP DataXMP");
    bytes.push(SECRET.len() as u8);
    bytes.extend(SECRET);
    bytes.push(0);
    bytes.extend(&plain[start..]);
    bytes.extend(SECRET);
    bytes
}

/// TIFF 4×2 xám: khối ảnh, chữ, GPS, toạ độ bản đồ, ICC và byte không thẻ nào trỏ tới. `compression` 7: khối ảnh là một JPEG.
fn tiff(little: bool, compression: u16, strip: &[u8]) -> Vec<u8> {
    let two = |value: u16| if little { value.to_le_bytes() } else { value.to_be_bytes() };
    let four = |value: u32| if little { value.to_le_bytes() } else { value.to_be_bytes() };
    let mut data: Vec<u8> = Vec::new();
    let mut place = |bytes: &[u8]| {
        let at = 8 + data.len() as u32;
        data.extend(bytes);
        data.resize(data.len().next_multiple_of(8), 0);
        at
    };
    let strip_at = place(strip);
    let text = place(SECRET);
    let xmp_block = xmp();
    let xmp_at = place(&xmp_block);
    let icc = place(b"colour-profile");
    let numbers: Vec<u8> = [12, 1, 34, 1, 5678, 100].iter().flat_map(|n| four(*n)).collect();
    let latitude = place(&numbers);
    let tie = place(&[&numbers[..], &numbers].concat());
    place(SECRET);
    let mut gps = two(1).to_vec();
    gps.extend([&two(2)[..], &two(5), &four(3), &four(latitude), &four(0)].concat());
    let gps_at = place(&gps);
    let short = |value: u16| [two(value), [0; 2]].concat();
    let entries: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (256, 3, 1, short(4)),
        (257, 3, 1, short(2)),
        (258, 3, 1, short(8)),
        (259, 3, 1, short(compression)),
        (262, 3, 1, short(1)),
        (270, 2, SECRET.len() as u32, four(text).to_vec()),
        (273, 4, 1, four(strip_at).to_vec()),
        (274, 3, 1, short(6)),
        (277, 3, 1, short(1)),
        (278, 3, 1, short(2)),
        (279, 4, 1, four(strip.len() as u32).to_vec()),
        (700, 1, xmp_block.len() as u32, four(xmp_at).to_vec()),
        (33922, 12, 6, four(tie).to_vec()),
        (34675, 7, 14, four(icc).to_vec()),
        (34853, 4, 1, four(gps_at).to_vec()),
    ];
    let mut directory = two(entries.len() as u16).to_vec();
    for (tag, kind, count, value) in entries {
        directory.extend([&two(tag)[..], &two(kind), &four(count), &value].concat());
    }
    directory.extend([0; 4]);
    let at = place(&directory);
    let mark: &[u8] = if little { b"II" } else { b"MM" };
    [mark, &two(42), &four(at), &data].concat()
}

fn boxed(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [&u32::try_from(data.len() + 8).unwrap().to_be_bytes()[..], kind, data].concat()
}

/// File kiểu HEIC: một ảnh, một mục EXIF, một mục XMP, byte thừa trong `mdat`, hộp lạ và đoạn phim ở cuối.
fn heif() -> Vec<u8> {
    let exif = [&[0; 4][..], &exif_block(6)].concat();
    let infe = |id: u16, kind: &[u8; 4]| {
        boxed(b"infe", &[&[2, 0, 0, 0][..], &id.to_be_bytes(), &[0, 0], kind, b"\0"].concat())
    };
    let items = [infe(1, b"hvc1"), infe(2, b"Exif"), infe(3, b"mime")].concat();
    let build = |mdat: u32| {
        let mut places = vec![0, 0, 0, 0, 0x44, 0, 0, 3];
        let xmp = xmp();
        let mut at = mdat;
        for (id, length) in [(1u16, 5), (2, exif.len()), (3, xmp.len())] {
            places.extend([&id.to_be_bytes()[..], &[0, 0, 0, 1], &at.to_be_bytes()].concat());
            places.extend((length as u32).to_be_bytes());
            at += length as u32;
        }
        let property = [&[0; 4][..], b"en\0", SECRET, b"\0"].concat();
        let properties =
            boxed(b"ipco", &[boxed(b"irot", &[1]), boxed(b"udes", &property)].concat());
        let children = [
            &[0; 4][..],
            &boxed(b"hdlr", &[0; 20]),
            &boxed(b"iinf", &[&[0, 0, 0, 0, 0, 3][..], &items].concat()),
            &boxed(b"iloc", &places),
            &boxed(b"iprp", &properties),
            &boxed(b"uuid", SECRET),
        ];
        [boxed(b"ftyp", b"heic\0\0\0\0mif1heic"), boxed(b"meta", &children.concat())].concat()
    };
    let mdat = build(0).len() as u32 + 8;
    let content = [b"PIXEL", &exif[..], &xmp(), SECRET].concat();
    [build(mdat), boxed(b"mdat", &content), boxed(b"mpvd", SECRET), SECRET[..5].to_vec()].concat()
}

fn icon() -> Vec<u8> {
    let picture = png(1);
    let mut bytes = b"\0\0\x01\0\x01\0\x14\x0a\0\0\x01\0\x20\0".to_vec();
    bytes.extend(u32::try_from(picture.len()).unwrap().to_le_bytes());
    bytes.extend(34u32.to_le_bytes());
    bytes.extend(SECRET);
    bytes.extend(picture);
    bytes.extend(SECRET);
    bytes
}

pub(crate) fn svg() -> Vec<u8> {
    use base64::Engine as _;
    let picture = base64::engine::general_purpose::STANDARD.encode(jpeg(6));
    // Chuỗi base64 dài thường bị ngắt dòng.
    let picture = picture.as_bytes().chunks(76).map(|line| String::from_utf8_lossy(line));
    let picture = picture.collect::<Vec<_>>().join("\n   ");
    let secret = String::from_utf8_lossy(SECRET);
    format!(
        "<?xml version=\"1.0\"?>\n<!-- {secret} --><?drawn {secret}?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" \
         title=\"a > b\"><metadata id=\"m\"><rdf:RDF><a/><b x=\"/>\">{secret}</b></rdf:RDF></metadata><style>\
         <![CDATA[p > q {{ background: url(data:image/svg+xml;utf8,%3Csvg%3E%3Cmetadata%3E{secret}%3C/metadata%3E\
         %3C/svg%3E) }}]]></style><image href=\"data:image/jpeg;base64,{picture}\"/><path d=\"M0 0\"/></svg>\n"
    )
    .into_bytes()
}

fn jxl() -> Vec<u8> {
    let parts = [
        boxed(b"JXL ", b"\x0D\x0A\x87\x0A"),
        boxed(b"ftyp", b"jxl \0\0\0\0jxl "),
        boxed(b"Exif", &exif_block(1)),
        boxed(b"xml ", &xmp()),
        boxed(b"brob", SECRET),
        boxed(b"jxlc", b"\xFF\x0Apixels"),
    ];
    parts.concat()
}

/// Mọi ảnh test: tên, loại, nội dung.
fn every() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let cut = |jpeg: Vec<u8>| {
        // Khối ảnh JPEG trong TIFF mang chính các đoạn metadata của nó.
        let end = jpeg.windows(2).position(|pair| pair == b"\xFF\xD9").unwrap() + 2;
        jpeg[..end].to_vec()
    };
    vec![
        ("jpeg", "image/jpeg", jpeg(6)),
        ("png", "image/png", png(6)),
        ("webp", "image/webp", webp(6)),
        ("gif", "image/gif", gif()),
        ("tiff", "image/tiff", tiff(true, 1, b"PIXELS!!")),
        ("tiff big-endian", "image/tiff", tiff(false, 1, b"PIXELS!!")),
        ("tiff jpeg", "image/tiff", tiff(true, 7, &cut(jpeg(1)))),
        ("heif", "image/heif", heif()),
        ("heif undeclared", "application/octet-stream", heif()),
        ("jxl", "image/jxl", jxl()),
        ("ico", "image/vnd.microsoft.icon", icon()),
        ("svg", "image/svg+xml", svg()),
    ]
}

async fn clean(kind: &str, source: &[u8]) -> Result<Plan, &'static str> {
    let mut reader = Reader::memory(Bytes::copy_from_slice(source));
    match plan_of(&mut reader, kind, 0).await {
        // Không nhận ra là ảnh: phát nguyên.
        Ok(None) => Ok(whole(source)),
        Ok(Some(plan)) => Ok(plan),
        Err(Stop::Refused(reason)) => Err(reason),
        Err(Stop::Failed(error)) => panic!("{error}"),
    }
}

fn whole(source: &[u8]) -> Plan {
    let mut plan = Plan::default();
    assert!(plan.keep(0..source.len() as u64).is_ok());
    plan
}

pub(crate) fn holds(bytes: &[u8], text: &[u8]) -> bool {
    bytes.windows(text.len()).any(|window| window == text)
}

/// `bytes` còn dấu vết nào của toạ độ giả không.
pub(crate) fn tells(bytes: &[u8]) -> bool {
    let little: Vec<u8> = LATITUDE.chunks(4).flat_map(|n| n.iter().rev().copied()).collect();
    holds(bytes, SECRET) || holds(bytes, &LATITUDE) || holds(bytes, &little) || holds(bytes, b"GPS")
}

#[tokio::test]
async fn khong_dinh_dang_nao_con_toa_do() {
    for (name, kind, source) in every() {
        assert!(tells(&source), "{name}: ảnh test phải mang toạ độ");
        let plan = clean(kind, &source).await.unwrap_or_else(|reason| panic!("{name}: {reason}"));
        let made = plan.apply(&source);
        assert_eq!(made.len() as u64, plan.size(), "{name}");
        assert!(!tells(&made), "{name}: {}", String::from_utf8_lossy(&made));
        // Làm sạch lần nữa không đổi gì: bản sạch vẫn là ảnh đúng cấu trúc.
        let again = clean(kind, &made).await.unwrap_or_else(|reason| panic!("{name}: {reason}"));
        assert_eq!(again.apply(&made), made, "{name}");
    }
}

/// Phát nguyên bản, từng đoạn bất kỳ và SHA-256 đều nói về cùng một dãy byte.
#[tokio::test]
async fn tung_doan_khop_ca_ban() {
    for (name, kind, source) in every() {
        let plan = Arc::new(clean(kind, &source).await.unwrap());
        let whole = plan.apply(&source);
        let source = Bytes::from(source);
        let size = plan.size();
        for start in (0..size).step_by(7) {
            for length in [1, 5, size] {
                let part = start..(start + length).min(size);
                let stream = plan.clone().stream(Reader::memory(source.clone()), part.clone());
                let read: Vec<Bytes> = stream.try_collect().await.unwrap();
                let expected = &whole[part.start as usize..part.end as usize];
                assert_eq!(read.concat(), expected, "{name} {part:?}");
            }
        }
        use sha2::Digest as _;
        let expected = crate::uploads::hex(&sha2::Sha256::digest(&whole));
        assert_eq!(plan.sha256(Reader::memory(source)).await.unwrap(), expected, "{name}");
    }
}

#[tokio::test]
async fn giu_diem_anh_huong_xoay_va_mau() {
    for (kind, source) in [("image/jpeg", jpeg(6)), ("image/png", png(6)), ("image/webp", webp(6))]
    {
        let made = clean(kind, &source).await.unwrap().apply(&source);
        let (before, after) =
            (image::load_from_memory(&source).unwrap(), image::load_from_memory(&made).unwrap());
        assert_eq!(before.to_rgb8(), after.to_rgb8(), "{kind}");
        let shown =
            |bytes: &[u8]| crate::variants::render::render(bytes, &[], 1_000_000).dimensions;
        assert_eq!(shown(&source), shown(&made), "{kind}: hướng xoay");
        assert_ne!(shown(&made), Some((before.width(), before.height())), "{kind}: có xoay");
    }
    let source = jpeg(1);
    let made = clean("image/jpeg", &source).await.unwrap().apply(&source);
    assert!(holds(&made, b"ICC_PROFILE\0\x01\x01colour") && !holds(&made, b"Exif"));
    let source = gif();
    let made = clean("image/gif", &source).await.unwrap().apply(&source);
    assert!(
        crate::variants::render::render(&made, &[4], 1_000)
            .thumbnails
            .unwrap_err()
            .contains("animated")
    );
    let source = tiff(true, 1, b"PIXELS!!");
    let made = clean("image/tiff", &source).await.unwrap().apply(&source);
    assert!(holds(&made, b"PIXELS!!") && holds(&made, b"colour-profile"));
    let source = heif();
    let made = clean("image/heif", &source).await.unwrap().apply(&source);
    assert!(holds(&made, b"PIXEL") && holds(&made, b"irot"));
    let made =
        String::from_utf8(clean("image/svg+xml", &svg()).await.unwrap().apply(&svg())).unwrap();
    assert!(
        made.contains("title=\"a > b\"") && made.contains("<path d=\"M0 0\"/></svg>"),
        "{made}"
    );
}

/// Ảnh không mang gì thừa thì phát đúng bản gốc.
#[tokio::test]
async fn anh_sach_san_thi_giu_nguyen() {
    let mut jpeg = Vec::new();
    ImageBuffer::from_pixel(9, 9, Rgb([1u8, 2, 3]))
        .write_to(&mut std::io::Cursor::new(&mut jpeg), ImageFormat::Jpeg)
        .unwrap();
    for (kind, source) in [("image/jpeg", jpeg), ("image/png", plain_png(9, 9, true))] {
        assert!(clean(kind, &source).await.unwrap().is_whole(source.len() as u64), "{kind}");
    }
}

/// Khối EXIF dựng lại chỉ mang hướng xoay.
#[test]
fn khoi_exif_nho_nhat() {
    for orientation in 2..=8 {
        assert_eq!(exif::orientation(&exif::minimal(Some(orientation))), Some(orientation));
        assert_eq!(exif::orientation(&exif_block(orientation)), Some(orientation));
    }
    assert_eq!(exif::orientation(&exif::minimal(None)), None);
    assert_eq!(exif::orientation(b"Exif\0\0II*\0\xFF\xFF\xFF\xFF"), None);
}

/// File hỏng: cắt ở mọi chỗ, đổi từng byte, độ dài giả. Không panic, không lặp mãi, và thứ được phát ra không bao giờ còn toạ
/// độ khi chỉ bị cắt cụt.
#[tokio::test]
async fn file_hong_khong_lam_hong_bo_doc() {
    for (name, kind, source) in every() {
        for end in 0..source.len() {
            if let Ok(plan) = clean(kind, &source[..end]).await {
                assert!(!tells(&plan.apply(&source[..end])), "{name} cắt ở {end}");
            }
        }
        for at in 0..source.len() {
            for value in [0, 0x7F, 0xFF] {
                let mut broken = source.clone();
                broken[at] = value;
                if let Ok(plan) = clean(kind, &broken).await {
                    assert_eq!(plan.apply(&broken).len() as u64, plan.size(), "{name} đổi ở {at}");
                }
            }
        }
    }
}

#[tokio::test]
async fn khong_lam_sach_duoc_thi_tu_choi() {
    let mut raw = tiff(true, 1, b"PIXELS!!");
    // Đổi thẻ chú thích thành `DNGVersion`: ảnh thô.
    let place = raw.windows(2).rposition(|pair| pair == 270u16.to_le_bytes()).unwrap();
    raw[place..place + 2].copy_from_slice(&50706u16.to_le_bytes());
    for (kind, source) in [
        ("image/vnd.adobe.photoshop", b"8BPS\0\x01".to_vec()),
        ("image/x-canon-cr2", b"II*\0\x10\0\0\0CR\x02\0".to_vec()),
        ("image/x-unknown", b"\x01\x02\x03".to_vec()),
        ("image/tiff", raw),
        ("image/jpeg", b"\xFF\xD8\xFF".to_vec()),
        ("image/png", b"\x89PNG\r\n\x1a\n".to_vec()),
        ("image/svg+xml", b"<svg exif:GPSLatitude=\"1\"/>".to_vec()),
    ] {
        assert!(clean(kind, &source).await.is_err(), "{kind}");
    }
    // Không phải ảnh: phát nguyên.
    for kind in ["application/pdf", "video/mp4", "text/plain", "application/octet-stream"] {
        let mut reader = Reader::memory(Bytes::from_static(b"%PDF-1.7 GPS"));
        assert!(plan_of(&mut reader, kind, 0).await.unwrap().is_none(), "{kind}");
    }
}

fn percent(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02X}")).collect()
}

fn base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Mọi chuỗi base64 dài trong `text`, đã giải mã.
fn inner(text: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    let runs = text.split(|byte| !(byte.is_ascii_alphanumeric() || b"+/=".contains(byte)));
    let engine = base64::engine::general_purpose::STANDARD;
    runs.filter(|run| run.len() > 60)
        .flat_map(|run| engine.decode(run).unwrap_or_default())
        .collect()
}

/// Nhãn của ảnh nhúng trong SVG do người viết file đặt: ảnh được nhận theo nội dung, viết kiểu nào cũng được làm sạch.
#[tokio::test]
async fn anh_nhung_trong_svg_nhan_theo_noi_dung() {
    let picture = base64(&jpeg(6));
    let page = base64(format!("<img src='data:image/jpeg;base64,{picture}'>").as_bytes());
    for link in [
        format!("href=\"data:;base64,{picture}\""),
        format!("href=\"data:img/jpeg;base64,{picture}\""),
        format!("href=\"data:text/plain;base64,{picture}\""),
        format!("href='DATA:binary/octet-stream;base64,{picture}'"),
        format!("href=\"data&#58;image&#47;jpeg;base64,{picture}\""),
        format!("href=\"data:text/html;base64,{page}\""),
        format!("style=\"background:url(&quot;data:image/jpeg;base64,{picture}&quot;)\""),
        format!("content=\"&lt;a style=&quot;image=data:image/jpeg,{picture};x=1;&quot;/&gt;\""),
    ] {
        let source = format!("<svg><image {link}/><path/></svg>").into_bytes();
        assert!(tells(&inner(&source)) || link.contains("html"), "{}", &link[..40]);
        let made = clean("image/svg+xml", &source).await;
        let made = made.unwrap_or_else(|reason| panic!("{}: {reason}", &link[..40]));
        let made = made.apply(&source);
        let pictures = inner(&made);
        assert!(pictures.len() > 500 && !tells(&pictures), "{}", &link[..40]);
        assert!(!tells(&inner(&pictures)) && made.ends_with(b"/><path/></svg>"), "{}", &link[..40]);
    }
    // Cách viết khác của cùng một ảnh: ngắt dòng, đuôi `#…`, chữ thay bằng ký hiệu của XML, CSS, JavaScript, không ghi nhãn.
    let lines = |width: usize, end: &str| {
        let parts = picture.as_bytes().chunks(width).map(|part| String::from_utf8_lossy(part));
        parts.collect::<Vec<_>>().join(end)
    };
    let drawn = format!("<svg><metadata>{}</metadata></svg>", String::from_utf8_lossy(SECRET));
    let coded = |text: &str| text.bytes().map(|byte| format!("&#{byte};")).collect::<String>();
    let icon = base64(b"<svg xmlns='http://www.w3.org/2000/svg'><path d='M0 0h9v9'/></svg>");
    let holder = base64(format!("<svg><image href='data:;base64,{picture}'/></svg>").as_bytes());
    for text in [
        format!("<image href=\"data:;base64,{picture}#x\"/>"),
        format!("<image href=\"data:image/jpeg;base64,{}\"/>", lines(76, "%0D%0A")),
        // Dòng đầu ngắn: phần mềm gập dòng tính cả phần đầu của thẻ.
        format!("<image href=\"data:image/jpeg;base64,{}\n{}\"/>", &picture[..8], &picture[8..]),
        format!("<image href=\"data:;base64,\n  {}\n{}\"/>", &picture[..5], &picture[5..]),
        format!(
            "<text>Put &lt;metadata&gt; in</text><image href=\"data:image/svg+xml,{}\"/>",
            percent(&drawn)
        ),
        format!("<image href=\"data:octet/stream;bas&#10;e64,{}&#32;\"/>", lines(60, "&#x0A;")),
        format!("<image href=\"data:image/svg+xml;base64,{}#icon\"/>", base64(drawn.as_bytes())),
        format!("<image href=\"data:image/svg+xml,{}\"/>", base64(drawn.as_bytes())),
        format!("<image href=\"data:image/svg+xml,{}\"/>", coded(&drawn)),
        format!("<image href=\"data:image/svg+xml,{}%0A#x\"/>", percent(&drawn)),
        format!("<image href=\"&#100;ata&#058;image/jpeg;base64,{picture}\"/>"),
        format!("<a b=\"data%3Aimage%2Fjpeg%3Bbase64%2C{}\"/>", picture.replace('+', "%2B")),
        format!("<style>a{{b:url(\\64 ata:image/jpeg;base64\\2c {})}}</style>", lines(60, "\\\n")),
        format!("<style><![CDATA[a{{b:url('data:image/svg,<svg>{drawn}')}}]]></style>"),
        format!("<script>x = \"{}\"</script>", picture.replace('/', "\\/").replace('+', "\\u002B")),
        format!("<image href=\"data:text/css,a%7Bb:url(%22data:;base64,{picture}%22)%7D\"/>"),
        format!(
            "<image href=\"data:text/css;base64,{}\"/>",
            base64(&[&b"/* \xE9 */ a{b:url(data:;base64,"[..], picture.as_bytes(), b")}"].concat())
        ),
        // Sơ đồ của draw.io: nhiều ảnh trong một thuộc tính, không ghi `;base64`.
        format!(
            "<g content=\"&lt;mxCell style=&quot;image=data:image/svg+xml,{icon};x=1;&quot;&gt;&lt;mxGeometry/&gt;\
             &lt;mxCell style=&quot;image=data:image/svg+xml,{holder};&quot;/&gt;\
             &lt;mxCell value=&quot;&amp;lt;metadata&amp;gt;SECRET-PLACE&amp;lt;/metadata&amp;gt;&quot;/&gt;\
             &lt;mxCell style=&quot;image=data:image/jpeg,{picture};&quot;/&gt;\"/>"
        ),
    ] {
        let source = format!("<svg>{text}<path/></svg>");
        let made = clean("image/svg+xml", source.as_bytes()).await;
        let made = made.unwrap_or_else(|reason| panic!("{text}: {reason}"));
        assert!(!made.is_whole(source.len() as u64), "{text}");
        let made = String::from_utf8(made.apply(source.as_bytes())).unwrap();
        let pictures = inner(made.as_bytes());
        assert!(
            !tells(made.as_bytes()) && !tells(&pictures) && !tells(&inner(&pictures)),
            "{text}"
        );
        assert!(made.ends_with("/><path/></svg>") || made.ends_with("><path/></svg>"), "{made}");
        // Chữ quanh ảnh giữ nguyên.
        for kept in ["#x\"/>", "#icon\"/>", "%22)%7D", "&gt;&lt;mxGeometry/&gt;", icon.as_str()] {
            assert_eq!(made.contains(kept), source.contains(kept), "{kept} {made}");
        }
    }
    // Ngay trong khai báo của file.
    let source =
        format!("<!DOCTYPE svg [<!ENTITY r \"{picture}\">]><svg><a b=\"data:;base64,&r;\"/></svg>");
    let made = clean("image/svg+xml", source.as_bytes()).await.unwrap().apply(source.as_bytes());
    assert!(!tells(&inner(&made)) && holds(&made, b"&r;"));
    // Không đọc chắc được: từ chối, không phát nguyên.
    let wide: Vec<u8> = drawn.encode_utf16().flat_map(u16::to_le_bytes).collect();
    for source in [
        "<svg><image href=\"data:image/jpeg,%ff%d8%ff%e1%00\"/></svg>".to_owned(),
        format!("<svg><image href=\"data:;base64,{}\"/></svg>", base64(&wide)),
        format!(
            "<svg><image href=\"data:image/x-psd;base64,{}\"/></svg>",
            base64(&[&b"8BPS\0"[..], &[1; 90]].concat())
        ),
        "<svg><g exif:GPSLatitude=\"1\"/></svg>".to_owned(),
    ] {
        assert!(clean("image/svg+xml", source.as_bytes()).await.is_err(), "{source}");
    }
    // File hết ngay giữa một mẩu: không panic.
    for end in ["&lt;", "&lt;metadata&gt;&lt;", "&amp;", "&", "%", "%3", "\\", "=", "AAAA="] {
        let source = format!("<svg/>{end}");
        assert_eq!(
            clean("image/svg+xml", source.as_bytes()).await.unwrap().size(),
            source.len() as u64
        );
    }
    for kind in ["image/svg+xml", "application/octet-stream", "text/xml"] {
        assert!(clean(kind, &wide).await.is_err(), "{kind}");
    }
    let many = "&lt;metadata&gt;".repeat(100_000);
    let mut unfinished = vec![format!("<svg><text>{many}</text></svg>&lt;/metadata")];
    unfinished.push(format!("<svg a=\"{many}&lt;/metadata\"/>"));
    unfinished
        .push(format!("<svg><style>{}%3C/metadata</style></svg>", many.replace("&lt;", "%3C")));
    unfinished.push(format!("<svg><![CDATA[{}</metadata]]></svg>", many.replace("&lt;", "<")));
    unfinished.push(format!("<svg><g {}/></svg>", "&lt;metadata \"\" ".repeat(100_000)));
    for source in unfinished {
        let _ = clean("image/svg+xml", source.as_bytes()).await;
    }
    let late = format!("<!--{}-->{drawn}", "x".repeat(super::SVG_HEAD as usize));
    assert!(clean("text/xml", late.as_bytes()).await.is_err());
    // Mẩu dở dang lặp hàng triệu lần: mỗi byte chỉ được đọc một số lần cố định, không thì mất hàng giờ.
    for many in [
        "&lt;metadata ",
        "&lt;metadata&gt;",
        "&lt;/metadata",
        "\\d\n",
        "data:,",
        "&amp;",
        "a ",
        "%",
    ] {
        let source = format!("<svg><text>{}</text></svg>", many.repeat(4_000_000 / many.len()));
        assert!(clean("image/svg+xml", source.as_bytes()).await.is_ok(), "{many}");
    }

    // Không phải ảnh, hay không đủ dài để là ảnh: không đụng tới.
    for whole in [
        "<svg><!DOCTYPE></svg>",
        "<!DOCTYPE svg [ <!-- don't --> <!ENTITY a \"b\"> ]><svg/>",
        "<svg><image href=\"data:image/png;base64,\"/><text>data:image/png…, and more</text></svg>",
        "<svg><style>a{src:url(data:font/woff2;base64,AAAA)}</style></svg>",
        "<!DOCTYPE svg [<!ENTITY ns \"http://www.w3.org/2000/svg\">]><svg xmlns=\"&ns;\"/>",
        "<svg><text>data: a, data: b, data: c, data: d, data: e, data: f</text></svg>",
        "<!DOCTYPE svg [ <!-- <!ENTITY x> --> ]><svg><style>g>#a{b:c}</style><text>#1</text></svg>",
        "<svg><text>&lt;metadata&gt;</text><text>&lt;/metadata&gt;</text></svg>",
        "<svg><g title=\"List&lt;Metadata\"/><g title='&lt;metadata&gt;' id='&lt;/metadata&gt;'/></svg>",
        "<svg><a href=\"/v8/developers/documentation/reference/objects\"/></svg>",
        "<svg><desc>&lt;metadata&gt; is where a drawing says what it shows.</desc></svg>",
        "<svg><desc>Write data:image/png;base64, followed by the content of the picture, encoded, \
         and nothing else at all in the address of the picture.</desc></svg>",
        "<svg id=\"metadata: a, b\"><text>100% d\\d &amp; data</text></svg>",
    ] {
        let plan = clean("image/svg+xml", whole.as_bytes()).await;
        let made =
            plan.unwrap_or_else(|reason| panic!("{whole}: {reason}")).apply(whole.as_bytes());
        assert_eq!(String::from_utf8(made).unwrap(), whole);
    }
}

/// File không khai là ảnh: SVG vẫn được làm sạch, ảnh thô của máy ảnh vẫn bị từ chối.
#[tokio::test]
async fn khong_khai_la_anh_van_nhan_ra() {
    for kind in ["application/octet-stream", "text/xml", "application/xml"] {
        for start in ["", "<?xml version=\"1.0\"?>\n<!-- x -->"] {
            let source = format!("{start}<svg><metadata>{}</metadata></svg>", "SECRET-PLACE");
            let made = clean(kind, source.as_bytes()).await.unwrap().apply(source.as_bytes());
            assert!(!tells(&made) && holds(&made, b"<svg>"), "{kind}");
        }
    }
    for start in [
        &b"FUJIFILMCCD-RAW 0201"[..],
        b"IIRO\x08\0\0\0",
        b"IIU\0\x08\0\0\0",
        b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom",
        b"FOVb\0\0\x03\0",
        b"\0MRM\0\0\0\0",
        b"gimp xcf v011\0",
    ] {
        let source = [start, &exif_block(1)].concat();
        for kind in ["application/octet-stream", "image/x-raw"] {
            assert!(clean(kind, &source).await.is_err(), "{:?}", String::from_utf8_lossy(start));
        }
    }
}

/// Chỗ mang chữ khác: chú thích trong dòng mã JPEG 2000, đuôi của BMP tiêu đề V5, khối EXIF thứ hai, bảng JPEG của TIFF.
#[tokio::test]
async fn cho_it_gap() {
    let comment = [&b"\xFF\x64\0\x10\0\x01"[..], SECRET].concat();
    let block = [&comment[..], b"\xFF\x93pixels"].concat();
    let length = (12 + block.len() as u32).to_be_bytes();
    let codes = [
        b"\xFF\x4F\xFF\x51\0\x04ab",
        &comment[..],
        b"\xFF\x90\0\x0A\0\0",
        &length,
        b"\0\x01",
        &block,
        b"\xFF\xD9",
        SECRET,
    ]
    .concat();
    let jp2 = [
        boxed(b"jP  ", b"\x0D\x0A\x87\x0A"),
        boxed(b"xml ", &xmp()),
        boxed(b"jp2h", &[boxed(b"ihdr", b"size"), boxed(b"uuid", SECRET)].concat()),
        boxed(b"jp2c", &codes),
    ]
    .concat();
    let made = clean("image/jp2", &jp2).await.unwrap().apply(&jp2);
    assert!(!tells(&made) && holds(&made, b"\xFF\x93pixels\xFF\xD9") && holds(&made, b"ihdrsize"));
    // Khối cuối không ghi độ dài.
    let mut open = codes.clone();
    let tile = open.windows(2).position(|pair| pair == b"\xFF\x90").unwrap();
    open[tile + 6..tile + 10].fill(0);
    let made = clean("image/jp2", &open).await.unwrap().apply(&open);
    assert!(!tells(&made) && holds(&made, b"\xFF\x93pixels\xFF\xD9"));
    for kind in ["image/jp2", "application/octet-stream"] {
        let made = clean(kind, &codes).await.unwrap().apply(&codes);
        assert!(!tells(&made) && holds(&made, b"\xFF\x93pixels\xFF\xD9"), "{kind}");
    }

    let mut bitmap = [0; 138 + 8];
    bitmap[..2].copy_from_slice(b"BM");
    let place = [(70, 0x4D42_4544), (126, 124 + 8), (130, 128)];
    for (at, value) in [(10, 138u32), (14, 124), (18, 2), (22, 1)].into_iter().chain(place) {
        bitmap[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    bitmap[28] = 24;
    let mut profile = [0; 128];
    profile[3] = 128;
    profile[36..40].copy_from_slice(b"acsp");
    let kept = [&bitmap[..], &profile].concat();
    let source = [&kept[..], SECRET].concat();
    assert_eq!(clean("image/bmp", &source).await.unwrap().apply(&source), kept);
    // Khai hồ sơ màu tới hết file mà ở đó không có hồ sơ: chỉ giữ điểm ảnh.
    bitmap[130] = 60;
    let source = [&bitmap[..], &[1; 60], SECRET].concat();
    assert_eq!(clean("image/bmp", &source).await.unwrap().apply(&source), bitmap);
    // Nén theo dãy: cỡ điểm ảnh ghi ở đầu file. Tiêu đề cổ: cạnh ghi bằng 2 byte.
    (bitmap[14], bitmap[30], bitmap[34], bitmap[130]) = (40, 1, 5, 0);
    let source = [&bitmap[..], SECRET].concat();
    assert_eq!(clean("image/bmp", &source).await.unwrap().apply(&source), bitmap[..143]);
    let old = [&b"BM\0\0\0\0\0\0\0\0\x1A\0\0\0\x0C\0\0\0\x01\0\x01\0\x01\0\x18\0RGB\0"[..], SECRET]
        .concat();
    assert_eq!(clean("image/bmp", &old).await.unwrap().apply(&old), old[..30]);

    // Bộ đọc nào cũng dùng khối EXIF đầu: khối sau không được đổi hướng xoay.
    let second = segment(0xE1, &[b"Exif\0\0", &exif_block(6)[..]].concat());
    let plain = jpeg(1);
    let source = [&plain[..plain.len() - 2], &[]].concat();
    let first = 4 + usize::from(u16::from_be_bytes([source[4], source[5]]));
    let source = [&source[..first], &second, &source[first..]].concat();
    assert!(!holds(&clean("image/jpeg", &source).await.unwrap().apply(&source), b"Exif"));
}

/// File nhỏ dựng để bắt đọc đi đọc lại một chỗ: hết ngân sách thì từ chối, và trong lúc làm vẫn nhường thread cho việc khác.
#[tokio::test]
async fn cong_viec_co_tran() {
    let image = {
        let whole = jpeg(1);
        let end = whole.windows(2).position(|pair| pair == b"\xFF\xD9").unwrap() + 2;
        [&whole[..2], &segment(0xEB, &vec![1; 60_000]), &whole[2..end]].concat()
    };
    // Icon có nhiều mục chồng nhau trên cùng một PNG.
    let picture =
        [&png(1)[..33], &super::png::chunk(b"teXt", &vec![0; 200_000]), &png(1)[33..]].concat();
    let count = 200u16;
    let mut icon = [&b"\0\0\x01\0"[..], &count.to_le_bytes()].concat();
    for index in 0..u32::from(count) {
        icon.extend([0; 8]);
        icon.extend((picture.len() as u32 - index).to_le_bytes());
        icon.extend((6 + 16 * u32::from(count)).to_le_bytes());
    }
    icon.extend(&picture);
    // TIFF có các thư mục cùng trỏ một mảng thư mục con.
    let count = 1000u32;
    let mut wide = b"II*\0\x08\0\0\0".to_vec();
    wide.extend(400u16.to_le_bytes());
    for _ in 0..400 {
        wide.extend(330u16.to_le_bytes());
        wide.extend(4u16.to_le_bytes());
        wide.extend(count.to_le_bytes());
        wide.extend((8 + 2 + 400 * 12 + 4u32).to_le_bytes());
    }
    wide.extend([0; 4]);
    (0..count).for_each(|at| wide.extend((at + 9).to_le_bytes()));
    let link =
        |bytes: &[u8]| format!("<svg><image href=\"data:;base64,{}\"/></svg>", base64(bytes));
    let many = format!("<svg>{}</svg>", link(&image).repeat(100));
    for (name, kind, source) in [
        ("icon", "image/x-icon", icon),
        ("tiff", "image/tiff", wide.clone()),
        ("tiff trong svg", "image/svg+xml", link(&wide).into_bytes()),
        ("nhiều ảnh", "image/svg+xml", many.into_bytes()),
    ] {
        let mut reader = Reader::memory(source.into()).within(3 * 1024 * 1024);
        let refused = plan_of(&mut reader, kind, 0).await;
        assert!(matches!(refused, Err(Stop::Refused(_))), "{name}");
    }
    // Đang đọc vài chục MiB từ bộ nhớ thì việc khác trên cùng thread vẫn chạy.
    let turns = std::cell::Cell::new(0);
    let long = [&image[..2], &segment(0xEB, &vec![1; 65_000]).repeat(400), &image[2..]].concat();
    let mut reader = Reader::memory(long.into());
    tokio::select! {
        biased;
        () = async { loop { turns.set(turns.get() + 1); tokio::task::yield_now().await; } } => {}
        done = plan_of(&mut reader, "image/jpeg", 0) => assert!(done.is_ok()),
    }
    assert!(turns.get() > 10, "{}", turns.get());
}

/// Chỗ nhớ có trần theo số ảnh và theo bộ nhớ: ảnh lâu không dùng bị bỏ trước.
#[test]
fn cho_nho_co_tran() {
    let plans = super::Plans::default();
    let key = |id: usize| {
        let tenant = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        (tenant, uuid::Uuid::from_u128(id as u128))
    };
    for id in 0..super::REMEMBERED + 10 {
        plans.cell(key(id));
    }
    assert_eq!(plans.held().cells.len(), super::REMEMBERED);
    assert_eq!(plans.held().order.len(), super::REMEMBERED);
    assert!(!plans.held().cells.contains_key(&key(9)) && plans.held().cells.contains_key(&key(10)));
    plans.cell(key(10));
    plans.weigh(key(10), super::REMEMBERED_WEIGHT);
    plans.weigh(key(20), 1);
    let held = plans.held();
    // Ảnh 10 vừa dùng nên ở lại tới cuối; nó nặng bằng cả trần nên mọi ảnh khác phải đi trước.
    assert!(held.weight <= super::REMEMBERED_WEIGHT, "{}", held.weight);
    assert_eq!(held.order.len(), held.cells.len());
    assert!(!held.cells.contains_key(&key(20)) && held.cells.contains_key(&key(10)));
}
