//! Phiên bản của một bản ghi (`updated_at`): kiểm `If-Match` trên dòng đã khoá, và dạng chuỗi mà tool MCP đọc rồi gửi lại
//! trong tham số `version` (MCP không có header).

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, changed, etag};

/// Trường `version` của kết quả: `ETag` bỏ dấu ngoặc.
pub(crate) fn text(version: Timestamp) -> String {
    etag(version).trim_matches('"').to_owned()
}

/// Tham số `version` của tool, đọc y như `If-Match` của REST (thiếu hay `*`: không kiểm).
pub(crate) fn expected(version: Option<&str>) -> Result<Option<Timestamp>, Error> {
    version.map_or(Ok(None), |version| IfMatch::from_value(version).expected())
}

/// 412 nếu bản ghi (đọc trong transaction ghi, dòng đã khoá) không còn ở phiên bản người gọi đã đọc.
pub(crate) fn require(current: Timestamp, expected: Option<Timestamp>) -> Result<(), Error> {
    if expected.is_some_and(|expected| expected != current) { Err(changed()) } else { Ok(()) }
}
