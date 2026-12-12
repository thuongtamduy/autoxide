//! Chống trùng theo loại tin: khoá unique `(tenant_id, kind, dedupe_key, channel)` thay `(tenant_id, dedupe_key,
//! channel)`. Vì: khoá do bên gọi đặt; chung một không gian cho mọi loại thì một tin loại này giữ khoá trước sẽ làm tin
//! loại khác cùng khoá (vd tin sự cố máy tự gửi) bị coi là "đã gửi".
//!
//! `down` dựng lại index cũ: hỏng nếu đã có hai loại tin cùng khoá cùng kênh trong một khách (xoá bớt trước khi lùi).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_dedupe_per_kind"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::unique("notifications_messages_kind_dedupe_idx")
                .on("notifications_messages", ["tenant_id", "kind", "dedupe_key", "channel"]),
        );
        plan.drop_index("notifications_messages_dedupe_idx", "notifications_messages");
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(
            Index::unique("notifications_messages_dedupe_idx")
                .on("notifications_messages", ["tenant_id", "dedupe_key", "channel"]),
        );
        plan.drop_index("notifications_messages_kind_dedupe_idx", "notifications_messages");
    }
}
