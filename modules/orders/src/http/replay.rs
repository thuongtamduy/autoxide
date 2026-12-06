//! Đánh dấu kết quả gửi lại cùng `Idempotency-Key` (UT-6 L3). Đường công khai không có principal nên
//! lớp idempotency của kernel bỏ qua; orders tự chống trùng, nên handler phải tự gắn
//! `Idempotent-Replayed: true` như kernel làm (`docs/guides/retries.md`) — bằng `http::Replayed` của kernel. Khác
//! kernel: thân là trạng thái hiện tại (đọc lại), không phải bản lưu của lần đầu — OpenAPI nói đúng như vậy.

use autoxide_kernel::unstable::http::Replayed;
use autoxide_kernel::unstable::reference::Submitted;

/// Thân `body`; lần gửi lại (`replayed`) mang header `Idempotent-Replayed: true`.
pub(super) fn marked<T>(body: T, replayed: bool) -> Replayed<T> {
    Replayed::new(body, replayed)
}

/// Lần gửi lại hay không, và giá trị bên trong.
pub(super) fn split<T>(submitted: Submitted<T>) -> (bool, T) {
    match submitted {
        Submitted::Created(value) => (false, value),
        Submitted::Replayed(value) => (true, value),
    }
}
