//! Index cho số tin chưa đọc (`GET /me/inbox/unread-count`) và hộp thư lọc chưa đọc (`?unread=true`): thay
//! `(tenant_id, user_id, read_at)` bằng `(tenant_id, user_id, read_at, done, id)`.
//!
//! Vì sao: số chưa đọc lọc `read_at IS NULL AND done = false`. Với index cũ, `done` không có trong index nên mỗi tin
//! chưa đọc phải tra lại dòng trong bảng (vài nghìn lần tra với người nhiều tin; SQLite còn chọn index
//! `(…, done, id)` rồi kiểm `read_at` từng dòng). Index mới chứa đủ cột lọc nên cả hai database đếm thẳng trên index
//! (SQLite `COVERING INDEX`, Postgres `Index Only Scan`). Thêm `id` ở cuối: trên SQLite trang hộp thư `unread=true`
//! (lọc thêm `done = false`) đi theo index này đúng thứ tự `id`; Postgres không coi `read_at IS NULL` là cột cố định
//! khi xét thứ tự nên trang đó vẫn đi `(…, done, id)` rồi lọc `read_at` (cũng không sắp lại). "Đánh dấu tất cả đã đọc" (lọc
//! `read_at IS NULL`) vẫn dùng phần đầu của index, nên index cũ thừa và bị bỏ.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "notifications_inbox";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_unread_count_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("notifications_inbox_unread_page_idx")
                .on(TABLE, ["tenant_id", "user_id", "read_at", "done", "id"]),
        );
        plan.drop_index("notifications_inbox_unread_idx", TABLE);
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("notifications_inbox_unread_idx")
                .on(TABLE, ["tenant_id", "user_id", "read_at"]),
        );
        plan.drop_index("notifications_inbox_unread_page_idx", TABLE);
    }
}
