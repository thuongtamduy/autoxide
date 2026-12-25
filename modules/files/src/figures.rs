//! Số liệu tổng quan: file không ai tải được vì kết quả quét virus — nhiễm (cách ly) hay quét hỏng hẳn — và còn chờ người
//! có `files.manage` xoá hay quét lại. File đã vào thùng rác là đã xử lý, không đếm.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::CallerScope;

use crate::entity::{FileRow, SCAN_FAILED, SCAN_INFECTED};
use crate::permissions::FILES_MANAGE;

pub(crate) struct FilesBlockedByScan;

#[autoxide_kernel::async_trait]
impl FigureSource for FilesBlockedByScan {
    fn figure(&self) -> Figure {
        Figure::count(
            "files.blocked_by_scan",
            "Files quarantined or not scanned after errors",
            FILES_MANAGE,
        )
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        // Đếm của cả khách: chỉ người giữ quyền ở nút gốc (kernel đã kiểm; kiểm lại để không dựa vào người gọi).
        scope.principal().require_at_root(&FILES_MANAGE)?;
        let read = scope.tenant().db().read();
        // Index `files_file_scan_idx` (`tenant_id`, `scan_status`, `id`): chỉ đọc các dòng của hai trạng thái này.
        let blocked = read
            .find::<FileRow>()
            .filter(FileRow::SCAN_STATUS.is_in([SCAN_INFECTED.to_owned(), SCAN_FAILED.to_owned()]));
        Ok(FigureValue::Count(blocked.count().await?))
    }
}

#[cfg(test)]
#[path = "figures_tests.rs"]
mod tests;
