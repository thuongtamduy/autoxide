//! Đọc số từ byte không tin cậy: ngoài khoảng thì `None`, không bao giờ panic.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Endian {
    Little,
    Big,
}

impl Endian {
    /// Thứ tự byte ghi ở đầu một khối TIFF.
    pub(crate) fn of(tiff: &[u8]) -> Option<Self> {
        match tiff.get(..2)? {
            b"II" => Some(Endian::Little),
            b"MM" => Some(Endian::Big),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Slice<'a> {
    pub bytes: &'a [u8],
    pub endian: Endian,
}

impl<'a> Slice<'a> {
    pub(crate) fn big(bytes: &'a [u8]) -> Self {
        Slice { bytes, endian: Endian::Big }
    }

    pub(crate) fn little(bytes: &'a [u8]) -> Self {
        Slice { bytes, endian: Endian::Little }
    }

    /// Số nguyên `width` (0 tới 8) byte ở `at`.
    pub(crate) fn number(&self, at: usize, width: usize) -> Option<u64> {
        let bytes = self.bytes.get(at..at.checked_add(width)?)?;
        let push = |value: u64, byte: &u8| (value << 8) | u64::from(*byte);
        Some(match self.endian {
            Endian::Big => bytes.iter().fold(0, push),
            Endian::Little => bytes.iter().rev().fold(0, push),
        })
    }

    pub(crate) fn u16(&self, at: usize) -> Option<u16> {
        self.number(at, 2).map(|value| value as u16)
    }

    pub(crate) fn u32(&self, at: usize) -> Option<u32> {
        self.number(at, 4).map(|value| value as u32)
    }

    pub(crate) fn tag(&self, at: usize) -> Option<[u8; 4]> {
        self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()
    }
}
