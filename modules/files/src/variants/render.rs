//! Dựng ảnh thu nhỏ từ byte của một ảnh không tin cậy (crate `image`, chỉ bật JPEG / PNG / WebP / GIF).
//!
//! Chống bom giải nén: đọc kích thước từ header TRƯỚC khi giải mã, ảnh quá `max_pixels` thì bỏ; giới hạn của `image`
//! (`Limits`: cạnh tối đa, bộ nhớ cấp phát tối đa) chặn thêm ở trong bộ giải mã. Ảnh động (GIF, WebP, APNG) bỏ qua.
//! Hàm chạy đồng bộ (tốn CPU): bên gọi đặt nó trong `spawn_blocking` với timeout.

use std::io::Cursor;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::{WebPDecoder, WebPEncoder};
use image::metadata::Orientation;
use image::{
    AnimationDecoder as _, DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, Limits,
};

/// Chất lượng JPEG của ảnh thu nhỏ (1–100).
const JPEG_QUALITY: u8 = 82;
/// Cạnh dài nhất bộ giải mã nhận, bất kể số pixel.
const MAX_SIDE: u32 = 16384;

/// Một ảnh thu nhỏ đã dựng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rendered {
    pub size: u32,
    pub content_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Kết quả đọc một ảnh.
#[derive(Debug)]
pub(crate) struct Rendering {
    /// Rộng, cao của ảnh gốc, đã xoay theo EXIF như ảnh thu nhỏ. Lấy từ header nên có cả khi ảnh không có ảnh thu nhỏ
    /// (ảnh động, quá lớn, nhỏ hơn mọi cỡ); `None`: header không đọc được.
    pub dimensions: Option<(u32, u32)>,
    /// `Err`: không dựng được (không phải ảnh nhận được, hỏng, quá lớn, ảnh động) — lý do để ghi log.
    pub thumbnails: Result<Vec<Rendered>, String>,
}

/// Kích thước của `source` và ảnh thu nhỏ cho từng cỡ trong `sizes` NHỎ HƠN cạnh dài của ảnh (không phóng to).
pub(crate) fn render(source: &[u8], sizes: &[u32], max_pixels: u64) -> Rendering {
    let mut dimensions = None;
    let thumbnails = thumbnails(source, sizes, max_pixels, &mut dimensions);
    Rendering { dimensions, thumbnails }
}

/// Thân của [`render`]; điền `dimensions` ngay khi đọc được header, trước mọi lý do bỏ ảnh.
fn thumbnails(
    source: &[u8],
    sizes: &[u32],
    max_pixels: u64,
    dimensions: &mut Option<(u32, u32)>,
) -> Result<Vec<Rendered>, String> {
    let reader = ImageReader::new(Cursor::new(source))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    let format = reader.format().ok_or("not a recognizable image")?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Gif
    ) {
        return Err(format!("{format:?} images get no thumbnails"));
    }
    let limits = limits(max_pixels);
    let mut reader = reader;
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
    let (width, height) = decoder.dimensions();
    // Ảnh chụp mang hướng xoay trong EXIF: xoay trước để ảnh thu nhỏ đứng đúng chiều.
    let orientation = decoder.orientation().map_err(|error| error.to_string())?;
    let shown = if turned(orientation) { (height, width) } else { (width, height) };
    *dimensions = Some(shown);
    if animated(source, format, &limits)? {
        return Err("animated images get no thumbnails".to_owned());
    }
    if u64::from(width) * u64::from(height) > max_pixels {
        return Err(format!("{width}x{height} is larger than {max_pixels} pixels"));
    }
    let longest = width.max(height);
    let sizes: Vec<u32> = sizes.iter().copied().filter(|size| *size < longest).collect();
    // Không có cỡ nào để dựng: kích thước đã có, khỏi giải mã.
    if sizes.is_empty() {
        return Ok(Vec::new());
    }
    // Xoay theo EXIF cấp phát thêm một bản ảnh, nằm ngoài giới hạn của bộ giải mã: tính cả nó vào ngân sách (ảnh 16 bit
    // hay ảnh cần xoay mà quá ngân sách thì bỏ, không để bộ nhớ vượt trần).
    let copies = if orientation == Orientation::NoTransforms { 1 } else { 2 };
    if decoder.total_bytes().saturating_mul(copies) > budget(max_pixels) {
        return Err(format!("{width}x{height} needs more memory than thumbnails may take"));
    }
    let mut image = DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    image.apply_orientation(orientation);
    let mut made = Vec::new();
    for size in sizes {
        let thumbnail = image.thumbnail(size, size);
        made.push(encode(&thumbnail, size)?);
    }
    Ok(made)
}

/// Hướng EXIF có đổi chỗ rộng và cao không (xoay 90° hay 270°, kèm lật hay không).
fn turned(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// Giới hạn của bộ giải mã: cạnh tối đa, bộ nhớ theo [`budget`].
fn limits(max_pixels: u64) -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(budget(max_pixels));
    limits
}

/// Ngân sách bộ nhớ của một lần dựng: 4 byte mỗi pixel (RGBA 8 bit) cộng 64 MiB đệm.
fn budget(max_pixels: u64) -> u64 {
    max_pixels.saturating_mul(4).saturating_add(64 * 1024 * 1024)
}

/// Ảnh động: GIF có hơn một khung, WebP động, APNG.
fn animated(source: &[u8], format: ImageFormat, limits: &Limits) -> Result<bool, String> {
    let error = |error: image::ImageError| error.to_string();
    match format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(source)).map_err(error)?;
            decoder.set_limits(limits.clone()).map_err(error)?;
            // Chỉ giải mã tới khung thứ hai (mỗi khung vẫn trong giới hạn).
            Ok(decoder.into_frames().take(2).count() > 1)
        }
        ImageFormat::WebP => {
            Ok(WebPDecoder::new(Cursor::new(source)).map_err(error)?.has_animation())
        }
        ImageFormat::Png => PngDecoder::with_limits(Cursor::new(source), limits.clone())
            .map_err(error)?
            .is_apng()
            .map_err(error),
        _ => Ok(false),
    }
}

/// Mã hoá: JPEG cho ảnh không trong suốt (nhỏ), WebP không mất mát khi có kênh trong suốt (JPEG không giữ được).
fn encode(image: &DynamicImage, size: u32) -> Result<Rendered, String> {
    let mut bytes = Vec::new();
    let content_type = if image.color().has_alpha() {
        let rgba = image.to_rgba8();
        rgba.write_with_encoder(WebPEncoder::new_lossless(&mut bytes))
            .map_err(|error| error.to_string())?;
        "image/webp"
    } else {
        let rgb = image.to_rgb8();
        rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY))
            .map_err(|error| error.to_string())?;
        "image/jpeg"
    };
    Ok(Rendered { size, content_type, width: image.width(), height: image.height(), bytes })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb, Rgba};

    /// PNG `width`×`height`, có kênh trong suốt hay không.
    pub(crate) fn png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        let format = ImageFormat::Png;
        if alpha {
            let image = ImageBuffer::from_fn(width, height, |x, _| Rgba([x as u8, 0, 0, 128]));
            image.write_to(&mut Cursor::new(&mut bytes), format).unwrap();
        } else {
            let image = ImageBuffer::from_fn(width, height, |x, y| Rgb([x as u8, y as u8, 7]));
            image.write_to(&mut Cursor::new(&mut bytes), format).unwrap();
        }
        bytes
    }

    #[test]
    fn giu_ti_le_khong_phong_to() {
        let made = render(&png(600, 300, false), &[64, 256, 1024], 1_000_000);
        assert_eq!(made.dimensions, Some((600, 300)));
        let made = made.thumbnails.unwrap();
        let shapes: Vec<_> = made
            .iter()
            .map(|made| (made.size, made.width, made.height, made.content_type))
            .collect();
        assert_eq!(shapes, [(64, 64, 32, "image/jpeg"), (256, 256, 128, "image/jpeg")]);
        // Nội dung đọc lại được đúng cỡ.
        let again = image::load_from_memory(&made[1].bytes).unwrap();
        assert_eq!((again.width(), again.height()), (256, 128));
    }

    #[test]
    fn anh_trong_suot_ra_webp() {
        let made = render(&png(300, 600, true), &[100], 1_000_000).thumbnails.unwrap();
        assert_eq!((made[0].content_type, made[0].width, made[0].height), ("image/webp", 50, 100));
    }

    #[test]
    fn anh_qua_lon_hong_hay_khong_phai_anh_thi_bo() {
        // Quá lớn để dựng ảnh thu nhỏ: header vẫn cho kích thước.
        let large = render(&png(2000, 2000, false), &[256], 1_000_000);
        assert_eq!(large.dimensions, Some((2000, 2000)));
        assert!(large.thumbnails.unwrap_err().contains("larger than"));
        let text = render(b"not an image at all", &[256], 1_000_000);
        assert!(text.dimensions.is_none() && text.thumbnails.is_err());
        let mut broken = png(300, 300, false);
        broken.truncate(broken.len() / 2);
        assert!(render(&broken, &[64], 1_000_000).thumbnails.is_err());
        // Header khai ảnh khổng lồ (bom giải nén): bị chặn trước khi giải mã.
        let mut bomb = png(1, 1, false);
        bomb[16..20].copy_from_slice(&60000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&60000u32.to_be_bytes());
        assert!(render(&bomb, &[64], 50_000_000).thumbnails.is_err());
    }

    /// JPEG `width`×`height` mang hướng EXIF `orientation` (1–8).
    pub(crate) fn turned_jpeg(width: u32, height: u32, orientation: u8) -> Vec<u8> {
        let mut plain = Vec::new();
        ImageBuffer::from_fn(width, height, |x, y| Rgb([x as u8, y as u8, 7]))
            .write_to(&mut Cursor::new(&mut plain), ImageFormat::Jpeg)
            .unwrap();
        // Đoạn APP1 ngay sau SOI: TIFF little-endian, một mục 0x0112 (Orientation, kiểu SHORT).
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
        let length = u16::try_from(exif.len() + 2).unwrap().to_be_bytes();
        let mut bytes = plain[..2].to_vec();
        bytes.extend([0xFF, 0xE1]);
        bytes.extend(length);
        bytes.extend(exif);
        bytes.extend(&plain[2..]);
        bytes
    }

    /// GIF động hai khung `width`×`height`.
    pub(crate) fn animated_gif(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        for shade in [10, 200] {
            let image = ImageBuffer::from_pixel(width, height, Rgba([shade, 0, 0, 255]));
            encoder.encode_frame(image::Frame::new(image)).unwrap();
        }
        drop(encoder);
        bytes
    }

    /// Kích thước báo ra cùng chiều với ảnh thu nhỏ ở cả tám hướng EXIF.
    #[test]
    fn kich_thuoc_theo_huong_exif() {
        for orientation in 1..=8 {
            let made = render(&turned_jpeg(200, 100, orientation), &[50], 1_000_000);
            let (shape, small) =
                if orientation < 5 { ((200, 100), (50, 25)) } else { ((100, 200), (25, 50)) };
            assert_eq!(made.dimensions, Some(shape), "{orientation}");
            let made = made.thumbnails.unwrap();
            assert_eq!((made[0].width, made[0].height), small, "{orientation}");
        }
    }

    #[test]
    fn anh_dong_va_anh_nho_van_co_kich_thuoc() {
        let moving = render(&animated_gif(300, 200), &[64], 1_000_000);
        assert_eq!(moving.dimensions, Some((300, 200)));
        assert!(moving.thumbnails.unwrap_err().contains("animated"));
        let small = render(&png(32, 16, false), &[64], 1_000_000);
        assert_eq!(small.dimensions, Some((32, 16)));
        assert!(small.thumbnails.unwrap().is_empty());
    }
}
