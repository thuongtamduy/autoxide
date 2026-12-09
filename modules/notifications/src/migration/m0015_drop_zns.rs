//! Bỏ kênh Zalo ZNS (thu gọn core 09/12/2026): ZNS là tên một nhà cung cấp, core không giữ hợp đồng riêng cho một nhà
//! cung cấp. Kênh nào cần mẫu đã duyệt kiểu ZNS thì module ngoài tự lo.
//!
//! - Tin ZNS còn chờ (`queued` / `deferred`) chuyển thành `canceled` với `skip_reason` = `channel_removed`: không còn
//!   bên gửi nào cho kênh này. Tin ZNS đã gửi giữ nguyên làm lịch sử.
//! - Xoá tuỳ chọn nhận và mẫu khách tự soạn (nháp, bản đã xuất bản, bản đang dùng) của kênh `zns`.
//! - Bỏ cột `zns_template_id` của bản nháp và bản đã xuất bản.
//!
//! `down` thêm lại cột (rỗng); dữ liệu đã bỏ thì không quay lại, nên migration đánh dấu không lùi được
//! (`irreversible`).

use autoxide_kernel::migration::{Alter, Plan, schema};

pub(crate) struct Migration;

const MESSAGES: &str = "notifications_messages";
const PREFERENCES: &str = "notifications_preferences";
const DRAFTS: &str = "notifications_template_drafts";
const VERSIONS: &str = "notifications_template_versions";
const LIVE: &str = "notifications_template_live";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_drop_zns"
    }

    // `autoxide rollback` không đi qua: tuỳ chọn và mẫu ZNS đã xoá không về; phải khôi phục bản sao lưu.
    fn irreversible(&self) -> bool {
        true
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bước thu hẹp cố ý — kênh ZNS bị bỏ khỏi core, trước 1.0 không giữ tương thích.
        // Câu UPDATE / DELETE thường, chạy như nhau trên SQLite và Postgres.
        plan.sql(format!(
            "UPDATE {MESSAGES} SET status = 'canceled', skip_reason = 'channel_removed' \
             WHERE channel = 'zns' AND status IN ('queued', 'deferred')"
        ));
        for table in [PREFERENCES, LIVE, VERSIONS, DRAFTS] {
            plan.sql(format!("DELETE FROM {table} WHERE channel = 'zns'"));
        }
        // SQLite chỉ bỏ được một cột mỗi câu `ALTER TABLE`.
        for table in [DRAFTS, VERSIONS] {
            // migration-safety: bỏ cố ý cột chỉ kênh ZNS dùng, trước 1.0 không giữ tương thích.
            plan.alter_table(Alter::table(table).drop_column("zns_template_id"));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for table in [DRAFTS, VERSIONS] {
            plan.alter_table(
                Alter::table(table).add_column(schema::string_len_null("zns_template_id", 64)),
            );
        }
    }
}
