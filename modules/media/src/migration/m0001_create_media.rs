//! Bảng `media_item` (item), `media_folder` (thư mục) và `media_lock`. Mọi bảng của
//! module `media` tên `media_…`.
//!
//! Hai quyết định chạy giống nhau trên cả hai database:
//!
//! - Thư mục gốc là UUID toàn số 0, không phải `NULL`: unique index coi hai `NULL` là
//!   khác nhau (cả SQLite lẫn Postgres), nên hai thư mục gốc cùng tên sẽ lọt.
//! - `name_key` (tên viết thường, để tìm và sắp) so sánh theo byte: SQLite mặc định đã
//!   vậy (`BINARY`); Postgres cần `COLLATE "C"`, không thì sắp theo locale của máy chủ.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

/// Cột `name_key`: chữ so sánh theo byte trên cả hai database.
fn name_key(backend: DatabaseBackend) -> schema::Column {
    let mut column = schema::text("name_key");
    if backend == DatabaseBackend::Postgres {
        column = column.extra("COLLATE \"C\"");
    }
    column
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_media"
    }

    fn up(&self, plan: &mut Plan) {
        let backend = plan.backend();
        plan.create_table(
            Table::new("media_folder")
                .column(schema::pk_uuid("id"))
                // Thư mục cha; thư mục gốc là UUID toàn số 0 (không `NULL`, xem trên).
                .column(schema::uuid("parent_id"))
                .column(schema::string_len("name", 255))
                .column(name_key(backend))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Trong một thư mục cha không có hai thư mục cùng tên (không phân biệt hoa thường):
        // database chặn, kể cả khi hai request tạo cùng lúc. Cũng phục vụ liệt kê con.
        plan.create_index(
            Index::unique("media_folder_parent_name_unique")
                .on("media_folder", ["parent_id", "name_key"]),
        );
        plan.create_index(
            Index::new("media_folder_name_idx").on("media_folder", ["name_key", "id"]),
        );
        plan.create_table(
            Table::new("media_item")
                .column(schema::pk_uuid("id"))
                // Thư mục chứa item; gốc là UUID toàn số 0. Không foreign key: thư mục
                // chỉ bị xoá khi trống, service kiểm trong transaction ghi.
                .column(schema::uuid("folder_id"))
                .column(schema::string_len("name", 255))
                .column(name_key(backend))
                .column(schema::string_len("content_type", 255))
                .column(schema::big_integer("size"))
                .column(schema::string_len("sha256", 64))
                .column(schema::integer_null("width"))
                .column(schema::integer_null("height"))
                .column(schema::text("alt"))
                .column(schema::text("title"))
                .column(schema::text("caption"))
                .column(schema::string_len("visibility", 16))
                // Phiên bản nội dung: khoá nơi lưu là `media/<id>/<version_id>`.
                .column(schema::uuid("version_id"))
                // Người tải lên: chỉ giữ ID, không foreign key sang `auth`. `NULL` khi
                // tài khoản đó đã bị xoá.
                .column(schema::uuid_null("uploaded_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone_null("trashed_at")),
        );
        // Mỗi index phục vụ một bộ lọc hay một cách sắp của `GET /media`, hoặc một job.
        for (name, columns) in [
            ("media_item_folder_idx", &["folder_id", "id"][..]),
            ("media_item_name_idx", &["name_key", "id"][..]),
            ("media_item_size_idx", &["size", "id"][..]),
            ("media_item_sha256_idx", &["sha256"][..]),
            ("media_item_trashed_idx", &["trashed_at"][..]),
            ("media_item_uploaded_by_idx", &["uploaded_by"][..]),
        ] {
            plan.create_index((Index::new(name)).on("media_item", columns));
        }
        // Một dòng duy nhất: lệnh đổi cây thư mục (chuyển thư mục) cập nhật dòng này trước,
        // nên chạy lần lượt — hai lệnh chuyển chéo nhau không tạo được vòng lặp.
        plan.create_table(
            Table::new("media_lock")
                .column(schema::string_len("name", 64).primary_key())
                .column(schema::big_integer("counter")),
        );
        plan.sql("INSERT INTO media_lock (name, counter) VALUES ('folder_tree', 0)");
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["media_lock", "media_item", "media_folder"] {
            plan.drop_table(table);
        }
    }
}
