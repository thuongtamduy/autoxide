//! Việc dọn dữ liệu của người đã xoá tài khoản đang bị giữ lại vì một module chưa dọn xong phần của nó. Job hoãn, không tính là một lần hỏng, nên
//! không bao giờ vào danh sách job hỏng: chờ quá một ngày thì ghi log cảnh báo và tăng số đo, để người vận hành thấy.

use std::time::Duration;

use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_kernel::unstable::job::Deferred;

/// Hoãn một việc đã chờ từ `since`: mới chờ thì hỏi lại sớm, chờ lâu thì thưa dần.
pub(crate) fn wait(since: Timestamp) -> Deferred {
    let now = Timestamp::now();
    if since < now - Span::from_hours(24) {
        metrics::counter!("privacy_deletions_held_total").increment(1);
        tracing::warn!(
            %since,
            "a module has not deleted the data of people without an account for over a day"
        );
        return Deferred::by(Duration::from_secs(3600));
    }
    let seconds = if since > now - Span::from_mins(10) { 15 } else { 600 };
    Deferred::by(Duration::from_secs(seconds))
}
