//! Kích thước đọc từ phần đầu của ảnh: đúng ở mọi định dạng, theo hướng xoay; ảnh hỏng hay cụt thì để trống, không bao giờ lỗi;
//! không đọc cả ảnh.

use std::io::Cursor;

use image::{ImageBuffer, ImageFormat, Rgb};

use super::*;
use crate::cleaned::tests::{boxed, exif_block, jpeg, png, segment, tiff, webp};
use crate::variants::render::tests::{animated_gif, turned_jpeg};

pub(crate) async fn size(content_type: &str, content: &[u8]) -> Option<Size> {
    read(Reader::memory(content.to_vec().into()), content_type).await.unwrap()
}

fn plain(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    ImageBuffer::from_fn(width, height, |x, y| Rgb([x as u8, y as u8, 7]))
        .write_to(&mut Cursor::new(&mut bytes), format)
        .unwrap();
    bytes
}

/// Đầu file BMP: bản thường (40 byte) hay bản cũ (12 byte).
fn bitmap(width: i32, height: i32, old: bool) -> Vec<u8> {
    let mut bytes = b"BM".to_vec();
    bytes.extend([0; 12]);
    if old {
        bytes.extend(12u32.to_le_bytes());
        bytes.extend((width as u16).to_le_bytes());
        bytes.extend((height as u16).to_le_bytes());
    } else {
        bytes.extend(40u32.to_le_bytes());
        bytes.extend(width.to_le_bytes());
        bytes.extend(height.to_le_bytes());
    }
    bytes.resize(bytes.len() + 32, 0);
    bytes
}

/// HEIC có hai mục; mục chính (số 2) mang các thuộc tính `own` (số hiệu trong `properties`), mục kia mang thuộc tính đầu.
fn heif(properties: &[Vec<u8>], own: &[u8], wide: bool) -> Vec<u8> {
    let mut links = vec![0, 0, 0, u8::from(wide)];
    links.extend(2u32.to_be_bytes());
    for (item, list) in [(1u16, &[1u8][..]), (2, own)] {
        links.extend(item.to_be_bytes());
        links.push(list.len() as u8);
        for index in list {
            // Bit đầu: bắt buộc hiểu.
            if wide { links.extend([0x80, *index]) } else { links.push(0x80 | index) }
        }
    }
    let list = [boxed(b"ipco", &properties.concat()), boxed(b"ipma", &links)].concat();
    let main = boxed(b"pitm", &[0, 0, 0, 0, 0, 2]);
    let meta = [&[0; 4][..], &boxed(b"hdlr", &[0; 20]), &main, &boxed(b"iprp", &list)].concat();
    [boxed(b"ftyp", b"heic\0\0\0\0mif1heic"), boxed(b"meta", &meta), boxed(b"mdat", b"PIXELS")]
        .concat()
}

fn ispe(width: u32, height: u32) -> Vec<u8> {
    boxed(b"ispe", &[&[0; 4][..], &width.to_be_bytes(), &height.to_be_bytes()].concat())
}

#[tokio::test]
async fn doc_dung_o_moi_dinh_dang() {
    for (kind, format) in [
        ("image/jpeg", ImageFormat::Jpeg),
        ("image/png", ImageFormat::Png),
        ("image/webp", ImageFormat::WebP),
    ] {
        assert_eq!(size(kind, &plain(321, 123, format)).await, Some((321, 123)), "{kind}");
    }
    // Ảnh động: khung chung.
    assert_eq!(size("image/gif", &animated_gif(300, 200)).await, Some((300, 200)));
    assert_eq!(size("image/bmp", &bitmap(640, 480, false)).await, Some((640, 480)));
    // Cao âm: hàng xếp từ trên xuống.
    assert_eq!(size("image/bmp", &bitmap(640, -480, false)).await, Some((640, 480)));
    assert_eq!(size("image/bmp", &bitmap(64, 48, true)).await, Some((64, 48)));
    // Khai một loại ảnh khác: đọc theo nội dung thật.
    assert_eq!(size("image/jpeg", &plain(5, 7, ImageFormat::Png)).await, Some((5, 7)));
}

/// WebP nén có mất mát (`VP8 `): khung 16×9 và 2 bit phóng to không thuộc kích thước.
#[tokio::test]
async fn webp_nen_mat_mat() {
    let mut frame = vec![0x30, 1, 0, 0x9D, 0x01, 0x2A];
    frame.extend((16u16 | 0x4000).to_le_bytes());
    frame.extend((9u16 | 0x8000).to_le_bytes());
    let mut content = b"RIFF\x16\0\0\0WEBPVP8 \x0A\0\0\0".to_vec();
    content.extend(frame);
    assert_eq!(size("image/webp", &content).await, Some((16, 9)));
}

/// WebP không mất mát bé nhất: cả file ngắn hơn đầu của bản mở rộng.
#[tokio::test]
async fn webp_khong_mat_mat_be_nhat() {
    // Rộng 2, cao 3: mỗi cạnh trừ 1, 14 bit.
    let mut content = b"RIFF\x12\0\0\0WEBPVP8L\x05\0\0\0\x2F".to_vec();
    content.extend((1u32 | 2 << 14).to_le_bytes());
    content.push(0);
    assert!(content.len() < 30);
    assert_eq!(size("image/webp", &content).await, Some((2, 3)));
    // Cụt trước khi hết hai cạnh: không đoán, ở cả ba kiểu.
    let whole = webp(1);
    for at in [20, 21, 24] {
        assert_eq!(size("image/webp", &content[..at]).await, None, "{at}");
        assert_eq!(size("image/webp", &whole[..at]).await, None, "{at}");
    }
    assert_eq!(size("image/webp", &whole[..29]).await, None);
}

/// Hai cạnh đã biết, phần tìm hướng xoay không đọc được: file cụt thì vẫn trả hai cạnh, nơi lưu đứt giữa chừng thì là lỗi, không ghi
/// một kích thước có thể chưa xoay.
#[tokio::test]
async fn cut_sau_khi_biet_hai_canh() {
    for (kind, whole) in [("image/png", png(6)), ("image/webp", webp(6))] {
        // Giữa khối mang hướng xoay.
        let at = whole.windows(4).position(|name| name.eq_ignore_ascii_case(b"exif")).unwrap();
        let cut = &whole[..at + 12];
        assert_eq!(size(kind, cut).await, Some((20, 10)), "{kind}");
        let first = bytes::Bytes::copy_from_slice(cut);
        let broken = Reader::broken(first, whole.len() as u64);
        assert!(read(broken, kind).await.is_err(), "{kind}");
    }
}

/// Ảnh thật mang metadata trước và sau dữ liệu: số trả ra theo hướng xoay ở cả tám hướng.
#[tokio::test]
async fn theo_huong_xoay() {
    for orientation in 1..=8 {
        let shown =
            |width, height| Some(if orientation < 5 { (width, height) } else { (height, width) });
        assert_eq!(size("image/jpeg", &turned_jpeg(200, 100, orientation)).await, shown(200, 100));
        assert_eq!(size("image/jpeg", &jpeg(orientation)).await, shown(48, 32), "{orientation}");
        assert_eq!(size("image/png", &png(orientation)).await, shown(20, 10), "{orientation}");
        assert_eq!(size("image/webp", &webp(orientation)).await, shown(20, 10), "{orientation}");
    }
    // TIFF 4×2 xoay 90 độ, hai thứ tự byte.
    for little in [true, false] {
        assert_eq!(size("image/tiff", &tiff(little, 1, b"PIXELS!!")).await, Some((2, 4)));
    }
}

/// Khối EXIF thứ hai không đổi hướng khối đầu đã nói; đoạn metadata trước khung bị đi qua, không bị đọc nhầm thành khung.
#[tokio::test]
async fn jpeg_nhieu_doan_truoc_khung() {
    let plain = plain(30, 20, ImageFormat::Jpeg);
    let exif = |turn| segment(0xE1, &[b"Exif\0\0", &exif_block(turn)[..]].concat());
    let fake = segment(0xFE, b"\xFF\xC0\0\x11\x08\x7F\xFF\x7F\xFF");
    let content = [&plain[..2], &fake, &exif(6), &exif(1), &[0xFF; 3], &plain[2..]].concat();
    assert_eq!(size("image/jpeg", &content).await, Some((20, 30)));
}

#[tokio::test]
async fn heif_theo_thuoc_tinh_cua_muc_chinh() {
    let turn = boxed(b"irot", &[1]);
    let half = boxed(b"irot", &[2]);
    let sides: Vec<u8> =
        [30u32, 1, 40, 2, 0, 1, 0, 1].iter().flat_map(|n| n.to_be_bytes()).collect();
    let properties = [ispe(160, 120), ispe(4000, 3000), turn, half, boxed(b"clap", &sides)];
    for wide in [false, true] {
        for (own, shown) in [
            // Không phải cỡ của ảnh thu nhỏ (mục số 1).
            (&[2][..], Some((4000, 3000))),
            (&[2, 3], Some((3000, 4000))),
            (&[2, 4], Some((4000, 3000))),
            // Cắt rồi xoay.
            (&[2, 5, 3], Some((20, 30))),
            (&[], None),
            (&[3], None),
            // Số hiệu không có thuộc tính nào.
            (&[0, 99, 2], Some((4000, 3000))),
        ] {
            let content = heif(&properties, own, wide);
            assert_eq!(size("image/heic", &content).await, shown, "{own:?} {wide}");
        }
    }
}

/// Cắt ảnh ở mọi chỗ, hay lật từng byte ở phần đầu: để trống hay ra một số, không lỗi, không panic.
#[tokio::test]
async fn anh_hong_thi_de_trong() {
    let images = [
        ("image/jpeg", jpeg(6)),
        ("image/png", png(6)),
        ("image/webp", webp(6)),
        ("image/gif", animated_gif(12, 8)),
        ("image/bmp", bitmap(4, 4, false)),
        ("image/tiff", tiff(true, 1, b"PIXELS!!")),
        ("image/heic", heif(&[ispe(8, 6), boxed(b"irot", &[1])], &[1, 2], false)),
    ];
    for (kind, content) in images {
        for end in 0..content.len().min(700) {
            size(kind, &content[..end]).await;
        }
        for at in 0..content.len().min(700) {
            let mut broken = content.clone();
            broken[at] ^= 0xFF;
            size(kind, &broken).await;
        }
        assert_eq!(size(kind, &content[..8]).await, None, "{kind}");
    }
    // Cạnh bằng 0 không phải kích thước.
    assert_eq!(size("image/bmp", &bitmap(0, 5, false)).await, None);
    for kind in ["image/svg+xml", "image/x-canon-cr2", "text/plain"] {
        assert_eq!(size(kind, b"<svg width=\"10\" height=\"10\"/>").await, None, "{kind}");
    }
    // Không khai là ảnh: không đọc.
    let png = plain(5, 5, ImageFormat::Png);
    assert_eq!(size("application/octet-stream", &png).await, None);
}
