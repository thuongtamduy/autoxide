//! Index cho nhật ký gửi (`GET /messages`, tool `list_messages`): danh sách lọc theo khách và tối đa một trong
//! `status`, `kind`, `channel`, `user_id`, sắp theo `id`. Mỗi đường lọc có một index khớp lọc + sắp + id, nên trang
//! đầu không đọc cả nhật ký rồi sắp. `(tenant_id, user_id, id)` đã có từ `m0001`; `(tenant_id, status)` được thay bằng
//! `(tenant_id, status, id)` (vẫn phục vụ mọi truy vấn theo trạng thái).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "notifications_messages";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_message_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("notifications_messages_page_idx").on(TABLE, ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("notifications_messages_status_page_idx")
                .on(TABLE, ["tenant_id", "status", "id"]),
        );
        plan.create_index(
            Index::new("notifications_messages_kind_page_idx")
                .on(TABLE, ["tenant_id", "kind", "id"]),
        );
        plan.create_index(
            Index::new("notifications_messages_channel_page_idx")
                .on(TABLE, ["tenant_id", "channel", "id"]),
        );
        plan.drop_index("notifications_messages_status_idx", TABLE);
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("notifications_messages_status_idx").on(TABLE, ["tenant_id", "status"]),
        );
        for name in [
            "notifications_messages_channel_page_idx",
            "notifications_messages_kind_page_idx",
            "notifications_messages_status_page_idx",
            "notifications_messages_page_idx",
        ] {
            plan.drop_index(name, TABLE);
        }
    }
}
