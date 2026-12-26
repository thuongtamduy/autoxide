//! Việc dọn dữ liệu của người đã xoá tài khoản đang bị giữ lại: một module chưa dọn xong phần của nó, hay một khách đang dời nên chưa biết ai
//! còn tài khoản. Job hoãn, không tính là một lần hỏng, nên không bao giờ vào danh sách job hỏng: chờ quá một ngày thì ghi log cảnh báo và
//! tăng số đo, để người vận hành thấy.

use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_kernel::unstable::job::Deferred;

/// Chờ module khác dọn xong.
pub(crate) const MODULES: &str = "modules";
/// Chờ khách đang dời, tách hay gộp.
const TENANTS: &str = "tenants_moving";

/// Hoãn một việc đã chờ từ `since`: mới chờ thì hỏi lại sớm, chờ lâu thì thưa dần.
pub(crate) fn wait(reason: &'static str, since: Timestamp) -> Deferred {
    let now = Timestamp::now();
    if since < now - Span::from_hours(24) {
        metrics::counter!("privacy_deletions_held_total", "reason" => reason).increment(1);
        tracing::warn!(
            reason,
            %since,
            "deleting the data of people without an account has been held for over a day"
        );
        return Deferred::by(Duration::from_secs(3600));
    }
    let seconds = if since > now - Span::from_mins(10) { 15 } else { 600 };
    Deferred::by(Duration::from_secs(seconds))
}

/// Đang có khách được dời, tách hay gộp thì chưa biết được ai còn tài khoản: hoãn job. Lỗi khác giữ nguyên.
pub(crate) fn put_off(error: Error) -> Error {
    if error.code() != crate::accounts::TENANTS_MOVING {
        return error;
    }
    let since = error.params().find(|(name, _)| *name == "since");
    let since = since.and_then(|(_, at)| at.parse().ok()).unwrap_or_else(Timestamp::now);
    wait(TENANTS, since).into()
}
