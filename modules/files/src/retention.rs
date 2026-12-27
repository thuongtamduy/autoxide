//! Hạn lưu dữ liệu của `files` khai cho danh mục lưu trữ của kernel (`Manifest::retention`, hiện ở bản xuất dữ liệu và
//! trang quyền riêng tư). Chỉ khai những gì code đang làm: các job dọn ở `cleanup.rs`, `uploads/cleanup.rs` và thùng
//! rác của kernel; test `retention_tests` ghim số ngày với hành vi thật của job.

use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};

use crate::config::{FilesConfig, UPLOAD_HOURS};

/// Dòng lượt tải lên đã kết thúc (xong, hỏng) được giữ thêm chừng này ngày sau hạn của lượt (`KEEP_ENDED` ở
/// `uploads/cleanup.rs`): hoàn tất gọi lại vẫn trả cùng file hay cùng lỗi.
pub(crate) const ENDED_UPLOAD_KEEP_DAYS: u32 = 7;

/// Hạn lưu của lượt tải lên, tính cho trường hợp dài nhất: lượt hoàn tất sát hạn rồi kẹt (hoàn tất đặt lại hạn thêm
/// `COMPLETION_DEADLINE`, job dọn mỗi giờ mới đánh `failed`), cộng một ngày biên cho độ trễ của job, cộng thời gian
/// giữ dòng đã kết thúc. Làm tròn lên ngày.
fn upload_days(config: Option<&FilesConfig>) -> u32 {
    // Chưa có cấu hình (manifest dựng trước `configure`): mặc định của `UPLOAD_HOURS` (24 giờ).
    let hours = config.map_or(24, |config| config.uploads.ttl.as_hours());
    let longest = hours.max(1) + crate::uploads::COMPLETION_DEADLINE.as_hours();
    u32::try_from((longest + 23) / 24)
        .unwrap_or(u32::MAX)
        .saturating_add(1)
        .saturating_add(ENDED_UPLOAD_KEEP_DAYS)
}

pub(crate) fn policies(config: Option<&FilesConfig>) -> [RetentionPolicy; 4] {
    [
        RetentionPolicy::new(
            "files.files",
            "Uploaded files: name, type, size, owner id and the content itself. Kept until the owner or an \
             administrator deletes them, or the account is deleted (then its files are deleted too, unless \
             another record still holds them). A file a module stored on a record about that person is deleted for good at \
             the same time, unless another record holds it. A file a record must keep cannot be deleted meanwhile. A file \
             stored with an end date is deleted, content included, by an hourly job once it has passed. A deleted file stays in the trash, restorable, for \
             `AUTOXIDE_TRASH_RETENTION_DAYS` days (30 by default) before a daily job deletes it and its content \
             for good; a daily job also deletes stored content that no row points to.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "files.uploads",
            "Upload sessions (who started them, file name and size, parts received). An upload not completed \
             within `AUTOXIDE_FILES_UPLOAD_HOURS` is removed with the parts already sent by an hourly job (an upload \
             being completed gets up to 48 more hours); the row of an upload that finished or failed is kept one \
             more week so repeating the completion call returns the same result.",
            DataCategory::Basic,
            Keep::Days(upload_days(config)),
        )
        .setting(UPLOAD_HOURS.name),
        RetentionPolicy::new(
            "files.share_links",
            "Public share links: hash of the link secret, creator id (and revoker id), end time and download counts \
             (never the secret itself). An expired or revoked link stops working at once; its row stays as access history \
             until its file is deleted for good or its creator's account is deleted.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "files.evidence",
            "Copies of files a module holds as evidence for one of its records (a complaint, a published version): name, \
             type, size and the content, without who uploaded it. Kept after the file or its uploader's account is \
             deleted, readable by that module only, until the date the module set (an hourly job then deletes it) or until \
             the module releases it.",
            DataCategory::Accounting,
            Keep::UntilDeleted,
        ),
    ]
}
