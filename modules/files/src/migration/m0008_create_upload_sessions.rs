//! Bảng của upload chia phần nối lại được (`sessions.rs`): `files_upload_sessions` (một phiên: file sẽ thành,
//! cỡ mỗi phần, hạn) và `files_upload_parts` (mỗi phần đã nhận: số thứ tự, cỡ, SHA-256). Nội dung của phần nằm ở
//! nơi lưu, khoá `files-parts/<phiên>/<id phần>`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_create_upload_sessions"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("files_upload_sessions")
                // `tenant_id` đứng đầu khoá chính: mọi truy vấn của một khách đi theo index.
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                // Người bắt đầu phiên. Chỉ giữ ID, không foreign key sang module `auth`.
                .column(schema::uuid("owner_id"))
                .column(schema::string_len("name", 255))
                .column(schema::string_len("content_type", 255))
                .column(schema::big_integer("size"))
                .column(schema::big_integer("part_size"))
                .column(schema::big_integer("part_count"))
                // SHA-256 của cả file nếu client khai lúc bắt đầu; kiểm khi hoàn tất.
                .column(schema::string_len_null("sha256", 64))
                // `pending`, `completing`, `completed` hay `failed`.
                .column(schema::string_len("status", 16))
                // File đã tạo khi hoàn tất (ID của `files_file`, cùng module; bằng ID phiên).
                .column(schema::uuid_null("file_id"))
                // `code` của lỗi lần hoàn tất gần nhất.
                .column(schema::string_len_null("error", 64))
                // Số lần hoàn tất ra file sai SHA-256 đã khai (tối đa 3, rồi `failed`).
                .column(schema::big_integer("mismatches"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("completed_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Job dọn quét mọi khách: phiên `pending` hết hạn (theo `expires_at` rồi `id`), phiên đã kết thúc cũ.
        plan.create_index(
            Index::new("files_upload_sessions_sweep_idx")
                .on("files_upload_sessions", ["status", "expires_at", "id"]),
        );
        // Phiên của một người (xoá tài khoản, xuất dữ liệu cá nhân).
        plan.create_index(
            Index::new("files_upload_sessions_owner_idx")
                .on("files_upload_sessions", ["tenant_id", "owner_id", "id"]),
        );
        plan.create_table(
            Table::new("files_upload_parts")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("session_id"))
                .column(schema::big_integer("number"))
                .column(schema::big_integer("size"))
                .column(schema::string_len("sha256", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Mỗi số thứ tự một phần trong một phiên; cũng là index của danh sách phần (theo số thứ tự: số thứ tự đã
        // duy nhất nên id không bao giờ phải phân định).
        plan.create_index(
            Index::unique("files_upload_parts_number_idx")
                .on("files_upload_parts", ["tenant_id", "session_id", "number"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("files_upload_parts");
        plan.drop_table("files_upload_sessions");
    }
}
