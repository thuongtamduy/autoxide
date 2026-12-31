//! Các nhánh hiếm của bộ làm sạch: file thật ít khi tới, nhưng sai ở đó thì hoặc lộ nơi chụp, hoặc từ chối ảnh lành.

use super::svg::is_svg;
use super::tests::{
    SECRET, base64, boxed, clean, exif_block, heif_of, holds, jpeg, segment, tells, webp,
};
use super::{Plan, plan_of};
use crate::cleaned::Reader;

async fn made(kind: &str, source: &[u8]) -> Vec<u8> {
    let plan = clean(kind, source).await;
    let source_text = String::from_utf8_lossy(&source[..source.len().min(60)]).into_owned();
    plan.unwrap_or_else(|reason| panic!("{source_text}: {reason}")).apply(source)
}

/// Phần tử đầu tiên của chữ có phải `svg` không, kể cả khi chữ hết giữa chừng.
#[test]
fn nhan_ra_svg() {
    for (text, answer) in [
        (&b"<svg/>"[..], Some(true)),
        (b"\xEF\xBB\xBF \n<svg:svg xmlns:svg='x'>", Some(true)),
        (b"<!DOCTYPE svg [ <!ENTITY a \"b\"> ]><svg>", Some(true)),
        // Mở đầu bằng thẻ đóng, hay bằng mã PHP: không phải SVG, kể cả khi mẩu đó chưa hết.
        (b"</svg><svg/>", Some(false)),
        (b"<?php echo '<svg/>'; ?><svg/>", Some(true)),
        (b"<?php echo '<svg/>';", Some(false)),
        (b"<html><svg/>", Some(false)),
        (b"svg", Some(false)),
        // Chưa đủ để biết.
        (b"", None),
        (b"  \n", None),
        (b"<", None),
        (b"<?xml version=\"1.0\"", None),
        (b"<!-- <svg/>", None),
        (b"<svg xmlns=\"x", None),
        (b"<html lang=\"x", Some(false)),
    ] {
        assert_eq!(is_svg(text), answer, "{}", String::from_utf8_lossy(text));
    }
}

/// File PHP hay HTML khai là loại chung chung thì không phải ảnh, phát nguyên.
#[tokio::test]
async fn chu_khong_phai_svg_thi_phat_nguyen() {
    for text in [&b"<?php echo '<svg><metadata/></svg>';"[..], b"</svg>", b"<html><body/></html>"] {
        let mut reader = Reader::memory(text.to_vec().into());
        assert!(plan_of(&mut reader, "application/octet-stream", 0).await.unwrap().is_none());
    }
}

/// `srcset`: cỡ ảnh đứng sau địa chỉ không thuộc ảnh, và còn nguyên sau khi ảnh được làm sạch.
#[tokio::test]
async fn co_anh_trong_srcset_con_nguyen() {
    let picture = base64(&jpeg(6));
    for size in ["2x", "1.5x", "1200w"] {
        let source = format!(
            "<svg><img srcset=\"data:image/jpeg;base64,{picture} {size}, /b.jpg 3x\"/></svg>"
        );
        let made = String::from_utf8(made("image/svg+xml", source.as_bytes()).await).unwrap();
        assert!(made.ends_with(&format!(" {size}, /b.jpg 3x\"/></svg>")), "{size}: {made}");
        assert!(!made.contains(&picture) && made.len() > 600, "{size}");
    }
}

/// Dấu câu của địa chỉ viết bằng ký hiệu của HTML, và bằng mã `\x` của JavaScript: ảnh vẫn được tìm ra.
#[tokio::test]
async fn dia_chi_viet_bang_ky_hieu() {
    let picture = base64(&jpeg(6));
    let coded = picture.replace('/', "&sol;").replace('+', "&plus;").replace('=', "&equals;");
    let (first, rest) = coded.split_at(coded.len() / 2 / 4 * 4);
    let escaped = picture.replace('/', "\\x2F").replace('+', "\\x2b");
    for text in [
        format!("<image href=\"data:image&sol;jpeg;base64&comma;{coded}\"/>"),
        format!("<a style=\"b:url(&apos;data:image/jpeg;base64,{coded}&apos;)\"/>"),
        format!(
            "<image href=\"data:image/jpeg;base64,&NewLine;&Tab;{first}&NewLine;&Tab;{rest}\"/>"
        ),
        format!("<script>x = \"data:image\\x2fjpeg;base64,{escaped}\"</script>"),
    ] {
        let source = format!("<svg>{text}<path/></svg>");
        let made = made("image/svg+xml", source.as_bytes()).await;
        assert!(made.ends_with(b"<path/></svg>") && made.len() < source.len(), "{text}");
        // Nửa đầu của ảnh gốc mang toạ độ; không đoạn nào của nó còn lại.
        assert!(!holds(&made, &picture.as_bytes()[100..160]), "{text}");
    }
}

/// Ảnh trong ảnh trong ảnh: tới mức sâu nhất vẫn sạch, sâu hơn thì từ chối. Thứ không phải ảnh ở mức đó (mã băm) thì để yên.
#[tokio::test]
async fn anh_long_nhau_co_tran() {
    let wrap = |inner: &[u8]| {
        format!("<svg><image href=\"data:image/svg+xml;base64,{}\"/></svg>", base64(inner))
    };
    let drawing = [b"<svg><metadata>", SECRET, b"</metadata><path d='M0 0h9v9'/></svg>"].concat();
    let mut text = drawing;
    for depth in 1..=3 {
        text = wrap(&text).into_bytes();
        let mut made = made("image/svg+xml", &text).await;
        for _ in 0..depth {
            let inner = String::from_utf8(made).unwrap();
            let start = inner.find("base64,").unwrap() + 7;
            let end = start + inner[start..].find('"').unwrap();
            use ::base64::Engine as _;
            let engine = ::base64::engine::general_purpose::STANDARD;
            made = engine.decode(&inner[start..end]).unwrap();
        }
        assert_eq!(String::from_utf8(made).unwrap(), "<svg><path d='M0 0h9v9'/></svg>");
    }
    let refused = clean("image/svg+xml", wrap(&text).as_bytes()).await.unwrap_err();
    assert!(refused.contains("inside pictures"), "{refused}");
    // Ở mức sâu nhất: chuỗi giải ra byte không phải chữ.
    let hash: Vec<u8> = (1..=60).map(|byte| byte | 0x80).collect();
    let mut text = format!("<svg><text>{}</text></svg>", base64(&hash)).into_bytes();
    for _ in 0..3 {
        text = wrap(&text).into_bytes();
    }
    assert!(clean("image/svg+xml", &text).await.unwrap().is_whole(text.len() as u64));
}

#[tokio::test]
async fn svg_dung_de_lam_kho_thi_tu_choi() {
    // Chữ UTF-16 nhúng trong ảnh, không phải SVG: các phép dò không đọc được nó.
    let wide: Vec<u8> =
        "<html><p>12 34 N</p></html>".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let source = format!("<svg><a href=\"data:text/html;base64,{}\"/></svg>", base64(&wide));
    let refused = clean("image/svg+xml", source.as_bytes()).await.unwrap_err();
    assert!(refused.contains("UTF-8"), "{refused}");
    // Hàng trăm nghìn chú thích vụn.
    let source = format!("<svg>{}</svg>", "<!---->a".repeat(100_001));
    let refused = clean("image/svg+xml", source.as_bytes()).await.unwrap_err();
    assert!(refused.contains("fragments"), "{refused}");
    // Phần mô tả không đóng.
    assert!(clean("image/svg+xml", b"<svg><metadata>").await.is_err());
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = [&kind[..], &(data.len() as u32).to_le_bytes(), data].concat();
    chunk.resize(chunk.len() + data.len() % 2, 0);
    chunk
}

/// WebP động: khung giữ nguyên, EXIF và XMP mất; metadata giấu trong một khung thì từ chối.
#[tokio::test]
async fn webp_dong() {
    let place = [0; 16];
    let film = |inner: &[u8]| {
        let body = [
            b"WEBP".to_vec(),
            chunk(b"VP8X", &[0x0E, 0, 0, 0, 19, 0, 0, 9, 0, 0]),
            chunk(b"ANIM", &[0; 6]),
            chunk(
                b"ANMF",
                &[&place[..], &chunk(b"ALPH", b"alpha"), &chunk(b"VP8 ", b"frame-1")].concat(),
            ),
            chunk(b"ANMF", &[&place[..], inner].concat()),
            chunk(b"EXIF", &exif_block(1)),
            chunk(b"XMP ", SECRET),
        ]
        .concat();
        [b"RIFF", &(body.len() as u32).to_le_bytes()[..], &body].concat()
    };
    let source = film(&chunk(b"VP8L", b"frame-2"));
    let made = made("image/webp", &source).await;
    assert!(tells(&source) && !tells(&made));
    for kept in [&b"ANIM"[..], b"alpha", b"frame-1", b"frame-2"] {
        assert!(holds(&made, kept));
    }
    // Độ dài ở đầu file đúng với bản phát ra.
    assert_eq!(u32::from_le_bytes(made[4..8].try_into().unwrap()) as usize, made.len() - 8);
    for hidden in [chunk(b"EXIF", SECRET), b"VP8 \xFF\0\0\0x".to_vec(), b"VP8".to_vec()] {
        assert!(clean("image/webp", &film(&hidden)).await.is_err());
    }
    // Byte đệm cuối bị thiếu: ảnh vẫn qua, bản phát ra đủ byte đệm.
    let plain = webp(1);
    let still = [&plain[12..30], &chunk(b"VP8 ", b"odd")[..11]].concat();
    let size = (still.len() as u32 + 4 + 1).to_le_bytes();
    let source = [&b"RIFF"[..], &size, b"WEBP", &still].concat();
    let made = self::made("image/webp", &source).await;
    assert!(made.ends_with(b"odd\0"));
}

/// Hộp ghi độ dài bằng 8 byte (file lớn): đọc như hộp thường, ở ngoài cũng như trong `meta`.
#[tokio::test]
async fn hop_ghi_do_dai_tam_byte() {
    let long = |kind: &[u8; 4], data: &[u8]| {
        [&1u32.to_be_bytes()[..], kind, &(data.len() as u64 + 16).to_be_bytes(), data].concat()
    };
    let source = heif_of(1, &[(b"hvc1", "", b"PIXELS")]);
    let find = |bytes: &[u8], name: &[u8]| bytes.windows(4).position(|part| part == name).unwrap();
    // Hộp `uuid` 20 byte trong `meta` đổi thành hộp dài cùng cỡ.
    let mut inner = source.clone();
    let at = find(&inner, b"uuid") - 4;
    inner[at..at + 20].copy_from_slice(&long(b"uuid", &SECRET[..4]));
    // Hộp lạ ngoài cùng, đứng sau `mdat`: bị cắt.
    let outer = [&source[..], &long(b"mpvd", SECRET)[..]].concat();
    // Vài byte cuối của `heif_of` không thành hộp: bỏ để hộp mới đứng đúng chỗ.
    let end = source.len() - 5;
    let outer = [&source[..end], &outer[source.len()..]].concat();
    for source in [inner, outer] {
        let made = made("image/heic", &source).await;
        assert!(!tells(&made) && holds(&made, b"PIXELS"));
    }
    // Độ dài không thể có.
    let mut broken = source[..end].to_vec();
    broken.extend([&1u32.to_be_bytes()[..], b"mpvd", &u64::MAX.to_be_bytes()].concat());
    assert!(clean("image/heic", &broken).await.is_err());
    // Hai hộp `meta`: không biết bộ đọc lấy hộp nào.
    let twice = [&source[..end], &boxed(b"meta", &[0; 4])].concat();
    assert!(clean("image/heic", &twice).await.is_err());
}

/// Ảnh HEIF mà dữ liệu của mục là một file JPEG: metadata bên trong nó cũng bị xoá.
#[tokio::test]
async fn jpeg_trong_heif() {
    let picture = jpeg(1);
    let source = heif_of(1, &[(b"jpeg", "", &picture)]);
    let made = made("image/heif", &source).await;
    assert!(tells(&source) && !tells(&made) && made.len() < source.len());
    let find = |bytes: &[u8]| bytes.windows(3).position(|part| part == b"\xFF\xD8\xFF").unwrap();
    let inner = &made[find(&made)..][..picture.len()];
    assert_eq!(
        image::load_from_memory(inner).unwrap().to_rgb8(),
        image::load_from_memory(&picture).unwrap().to_rgb8()
    );
}

/// Dấu Adobe (cách trộn màu của ảnh CMYK) được giữ khi đúng dạng, chữ nối vào nó thì không.
#[tokio::test]
async fn dau_adobe_cua_jpeg() {
    let plain = crate::variants::render::tests::turned_jpeg(16, 8, 1);
    let mark = b"Adobe\0\x64\0\0\0\0\x01";
    for (payload, kept) in [(mark.to_vec(), true), ([&mark[..], SECRET].concat(), false)] {
        let source = [&plain[..2], &segment(0xEE, &payload), &plain[2..]].concat();
        let made = made("image/jpeg", &source).await;
        assert_eq!(holds(&made, b"Adobe"), kept);
        assert!(!tells(&made));
    }
}

/// Nơi lưu trả ít byte hơn lúc lập bản sạch: luồng phát dừng bằng lỗi, không giả vờ đã xong.
#[tokio::test]
async fn noi_dung_ngan_di_thi_luong_phat_bao_loi() {
    use futures_util::TryStreamExt as _;
    let mut plan = Plan::default();
    plan.keep(0..100).unwrap();
    let plan = std::sync::Arc::new(plan);
    let whole = Reader::memory(vec![7; 100].into());
    let sent: Vec<bytes::Bytes> = plan.clone().stream(whole, 10..40).try_collect().await.unwrap();
    assert_eq!(sent.concat(), [7; 30]);
    let short = Reader::memory(vec![7; 60].into());
    assert!(plan.stream(short, 0..100).try_collect::<Vec<_>>().await.is_err());
}
