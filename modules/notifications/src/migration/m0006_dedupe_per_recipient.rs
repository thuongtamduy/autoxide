//! Chống trùng theo người nhận: cột `notifications_messages.recipient_key` (người nhận đã chuẩn hoá: `user:<id>`,
//! `email:<SHA-256 của địa chỉ>`, `phone:<SHA-256 của số E.164>`; không giữ địa chỉ; quá hạn lưu job dọn thay bằng `purged:<id>`) và khoá unique `(tenant_id, kind, dedupe_key, recipient_key, channel)` thay
//! `(tenant_id, kind, dedupe_key, channel)`.
//!
//! Vì sao: khoá do người gọi đặt; chung một không gian cho mọi người nhận thì kết quả của một yêu cầu phụ thuộc vào
//! tin đã gửi tới người KHÁC với cùng khoá — người gọi dò được ai là quản trị viên (gửi `tenant_admins` khoá `K`, rồi
//! `user_id = X` khoá `K:X`: tin cũ trả lại đúng khi X là quản trị viên) hay ai đã nhận một khoá. `dedupe_key` đứng
//! trước `recipient_key` để tra theo (loại, khoá) của lần gửi theo nhóm vẫn đi index này.
//!
//! Tin ghi trước cột này có `recipient_key` rỗng (bản 0.x, không dựng lại từ `user_id` / `address`): yêu cầu gọi lại
//! qua lần nâng cấp có thể gửi thêm một lần. `down` dựng lại index cũ: hỏng nếu đã có hai người nhận cùng loại, cùng
//! khoá, cùng kênh trong một khách (xoá bớt trước khi lùi).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "notifications_messages";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_dedupe_per_recipient"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE).add_column(schema::string_len("recipient_key", 64).default("")),
        );
        plan.create_index(
            Index::unique("notifications_messages_recipient_dedupe_idx")
                .on(TABLE, ["tenant_id", "kind", "dedupe_key", "recipient_key", "channel"]),
        );
        plan.drop_index("notifications_messages_kind_dedupe_idx", TABLE);
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(
            Index::unique("notifications_messages_kind_dedupe_idx")
                .on(TABLE, ["tenant_id", "kind", "dedupe_key", "channel"]),
        );
        plan.drop_index("notifications_messages_recipient_dedupe_idx", TABLE);
        plan.alter_table(Alter::table(TABLE).drop_column("recipient_key"));
    }
}
