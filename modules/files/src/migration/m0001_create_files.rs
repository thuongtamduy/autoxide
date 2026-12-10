//! The one migration of module `files`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "files";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_files"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in ["files_uploads", "files_upload_parts", "files_file"] {
            plan.drop_table(table);
        }
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("files_file")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            // Người tải lên. Chỉ giữ ID, không foreign key sang module `auth`.
            .column(schema::uuid("owner_id"))
            .column(schema::string_len("name", 255))
            .column(schema::string_len("content_type", 255))
            .column(schema::big_integer("size"))
            // SHA-256 của nội dung, dạng hex: client kiểm file tải về còn nguyên.
            .column(schema::string_len("sha256", 64))
            .column(schema::timestamp_with_time_zone("created_at"))
            // Quét virus: `unscanned`, `pending_scan`, `clean`, `infected` hay `scan_failed`.
            .column(schema::string_len("scan_status", 16))
            // Tên mẫu virus (file nhiễm) hay lý do quét hỏng.
            .column(schema::string_len_null("scan_threat", 255))
            .column(schema::timestamp_with_time_zone_null("scanned_at"))
            // Mã của lần yêu cầu quét gần nhất: job quét mang nó, kết quả cũ không ghi đè lần mới.
            .column(schema::uuid_null("scan_id"))
            // Thùng rác: xoá file là đưa vào thùng rác; nội dung giữ tới khi xoá vĩnh viễn.
            .soft_delete(),
    );
    // Danh sách file (còn sống) của một người, phân trang theo ID.
    plan.create_index(
        Index::new("files_file_owner_idx")
            .on("files_file", ["tenant_id", "owner_id", "id"])
            .live_only(),
    );
    // Thùng rác: danh sách của một người theo ID, và job dọn quét theo `deleted_at`.
    plan.create_index(
        Index::new("files_file_trash_idx")
            .on("files_file", ["tenant_id", "owner_id", "id", "deleted_at"])
            .trashed_only(),
    );
    // Khu cách ly: file theo trạng thái quét (kể cả trong thùng rác), phân trang theo ID.
    plan.create_index(
        Index::new("files_file_scan_idx").on("files_file", ["tenant_id", "scan_status", "id"]),
    );
    // Job dọn mỗi giờ quét mọi khách: file chờ quét quá lâu (`scan_id` là UUIDv7, mang lúc xin quét).
    plan.create_index(
        Index::new("files_file_scan_sweep_idx").on("files_file", ["scan_status", "scan_id"]),
    );
    plan.create_table(
        Table::new("files_upload_parts")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("upload_id"))
            .column(schema::big_integer("number"))
            .column(schema::big_integer("size"))
            .column(schema::string_len("sha256", 64))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    // Mỗi số thứ tự một phần trong một lượt; cũng là index của danh sách phần theo số thứ tự.
    plan.create_index(
        Index::unique("files_upload_parts_number_idx")
            .on("files_upload_parts", ["tenant_id", "upload_id", "number"]),
    );
    plan.create_table(
        Table::new("files_uploads")
            // `tenant_id` đứng đầu khoá chính: mọi truy vấn của một khách đi theo index.
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            // Người bắt đầu lượt. Chỉ giữ ID, không foreign key sang module `auth`.
            .column(schema::uuid("owner_id"))
            .column(schema::string_len("name", 255))
            .column(schema::string_len("content_type", 255))
            .column(schema::big_integer("size"))
            .column(schema::big_integer("part_size"))
            .column(schema::big_integer("part_count"))
            // SHA-256 của cả file nếu client khai lúc bắt đầu; kiểm khi hoàn tất.
            .column(schema::string_len_null("sha256", 64))
            // `server` (gửi về máy chủ này) hay `storage` (gửi thẳng lên S3).
            .column(schema::string_len("target", 16))
            // Object tạm trên nơi lưu và ID multipart upload của nó (`storage`).
            .column(schema::string_len_null("storage_key", 512))
            .column(schema::string_len_null("multipart_id", 1024))
            // `pending`, `completing`, `completed` hay `failed`.
            .column(schema::string_len("status", 16))
            // File đã tạo khi hoàn tất (ID của `files_file`, cùng module; bằng ID lượt).
            .column(schema::uuid_null("file_id"))
            // `code` của lỗi khiến lượt hỏng.
            .column(schema::string_len_null("error", 64))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone_null("completed_at"))
            .primary_key(["tenant_id", "id"]),
    );
    // Lượt của một người (xoá tài khoản, xuất dữ liệu cá nhân).
    plan.create_index(
        Index::new("files_uploads_owner_idx").on("files_uploads", ["tenant_id", "owner_id", "id"]),
    );
    // Job dọn quét mọi khách: lượt `pending` / `completing` quá hạn (theo `expires_at` rồi `id`), lượt đã kết thúc cũ.
    plan.create_index(
        Index::new("files_uploads_sweep_idx").on("files_uploads", ["status", "expires_at", "id"]),
    );
}
