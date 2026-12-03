//! Bảng `files_file`: thông tin của mỗi file đã tải lên. Nội dung nằm ở nơi lưu
//! (`Storage`), khoá `files/<id>`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_file"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("files_file")
                .column(schema::pk_uuid("id"))
                // Người tải lên. Chỉ giữ ID, không foreign key sang module `auth`.
                .column(schema::uuid("owner_id"))
                .column(schema::string_len("name", 255))
                .column(schema::string_len("content_type", 255))
                .column(schema::big_integer("size"))
                // SHA-256 của nội dung, dạng hex: client kiểm file tải về còn nguyên.
                .column(schema::string_len("sha256", 64))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Danh sách file của một người, phân trang theo ID.
        plan.create_index(Index::new("files_file_owner_idx").on("files_file", ["owner_id", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("files_file");
    }
}
