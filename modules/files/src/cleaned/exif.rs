//! Khối EXIF: chỉ đọc hướng xoay, và dựng lại khối chỉ mang hướng xoay.

use super::bytes::{Endian, Slice};

/// Thẻ hướng xoay của ảnh.
pub(crate) const ORIENTATION: u16 = 0x0112;

/// Hướng xoay (2–8) trong khối EXIF `block` (có hay không có tiền tố `Exif\0\0`). `None`: không có, không đọc được, hay là
/// hướng mặc định — đều không cần mang theo.
pub(crate) fn orientation(block: &[u8]) -> Option<u8> {
    let tiff = block.strip_prefix(b"Exif\0\0").unwrap_or(block);
    let endian = Endian::of(tiff)?;
    let read = Slice { bytes: tiff, endian };
    let directory = usize::try_from(read.u32(4)?).ok()?;
    let count = usize::from(read.u16(directory)?);
    for index in 0..count {
        let entry = directory.checked_add(2 + index * 12)?;
        if read.u16(entry)? == ORIENTATION {
            // Kiểu SHORT (3), một giá trị nằm ngay trong mục.
            let value = (read.u16(entry + 2)? == 3).then(|| read.u16(entry + 8)).flatten()?;
            return u8::try_from(value).ok().filter(|value| (2..=8).contains(value));
        }
    }
    None
}

/// Khối TIFF nhỏ nhất: chỉ hướng xoay `orientation`, hay không mục nào.
pub(crate) fn minimal(orientation: Option<u8>) -> Vec<u8> {
    let mut block = b"MM\0*\0\0\0\x08".to_vec();
    match orientation {
        Some(value) => {
            block.extend_from_slice(b"\0\x01\x01\x12\0\x03\0\0\0\x01\0");
            block.extend_from_slice(&[value, 0, 0]);
        }
        None => block.extend_from_slice(b"\0\0"),
    }
    block.extend_from_slice(b"\0\0\0\0");
    block
}
