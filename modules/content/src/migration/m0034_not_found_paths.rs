//! Đếm đường dẫn 404 của website (bước 67): `GET /public/resolve` không
//! thấy gì thì cộng một lượt vào dòng (website, đường dẫn, ngày). Không lưu IP hay gì về người xem; giữ
//! 30 ngày. Kiểm tra sức khoẻ website đọc bảng này để gợi ý chuyển hướng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0034_not_found_paths"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_not_found_paths")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Website (nút) được hỏi; website của cả khách là nút gốc.
                .column(schema::uuid("org_id"))
                // SHA-256 (hex) của ngôn ngữ + đường dẫn: khoá ngắn cố định cho index unique.
                .column(schema::string_len("path_hash", 64))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("path", 512))
                // Ngày UTC `YYYY-MM-DD` (chuỗi: so sánh và gộp giống nhau trên cả hai database).
                .column(schema::string_len("day", 10))
                .column(schema::big_integer("hits")),
        );
        plan.create_index(
            Index::unique("content_not_found_paths_unique")
                .on("content_not_found_paths", ["tenant_id", "org_id", "path_hash", "day"]),
        );
        plan.create_index(
            Index::new("content_not_found_paths_day_idx")
                .on("content_not_found_paths", ["tenant_id", "org_id", "day"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_not_found_paths");
    }
}
