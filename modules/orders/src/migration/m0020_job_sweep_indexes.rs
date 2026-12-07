//! Index cho các job quét MỌI khách của database (`expire_unpaid`, `complete_delivered`, `expire_unaccepted`,
//! `recover_checkouts`, `purge_carts`): câu của job không lọc `tenant_id`, nên index bắt đầu bằng `tenant_id` không
//! dùng được và mỗi phút là một lần quét cả bảng (cùng lỗi đã sửa cho lượt hoàn ở m0018). Index mới bỏ `tenant_id`
//! khỏi đầu, thêm `id` khi job duyệt theo keyset; index cũ cùng cột (sau `tenant_id`) không còn câu nào cần nên xoá
//! (`down` tạo lại). Chỉ thêm / bớt index: không phá bản đang chạy.

use autoxide_kernel::migration::Plan;

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 5] = [
    // `expire_unpaid`: đơn chờ thanh toán quá hạn.
    ("orders_orders", "orders_orders_due_sweep_idx", &["status", "payment_due_at"]),
    // `complete_delivered`: đơn đã giao, duyệt theo (giờ giao, id).
    ("orders_orders", "orders_orders_delivered_sweep_idx", &["status", "delivered_at", "id"]),
    // `expire_unaccepted`: đơn đã xác nhận cửa hàng chưa nhận, duyệt theo (giờ xác nhận, id).
    ("orders_orders", "orders_orders_confirmed_sweep_idx", &["status", "confirmed_at", "id"]),
    // `recover_checkouts`: lượt đặt treo ở `reserving`.
    ("orders_checkouts", "orders_checkouts_state_sweep_idx", &["state", "created_at"]),
    // `purge_carts`: giỏ hết hạn.
    ("orders_carts", "orders_carts_expires_sweep_idx", &["expires_at"]),
];

/// Index cũ (có `tenant_id` đứng đầu) chỉ phục vụ chính các job trên: xoá khi lên, tạo lại khi xuống.
const REPLACED: [(&str, &str, &[&str]); 4] = [
    ("orders_orders", "orders_orders_due_idx", &["tenant_id", "status", "payment_due_at"]),
    ("orders_orders", "orders_orders_delivered_idx", &["tenant_id", "status", "delivered_at"]),
    ("orders_checkouts", "orders_checkouts_state_idx", &["tenant_id", "state", "created_at"]),
    ("orders_carts", "orders_carts_expires_idx", &["tenant_id", "expires_at"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0020_job_sweep_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, name, columns) in ADDED {
            super::index(plan, table, name, columns, false);
        }
        for (table, name, _) in REPLACED {
            plan.drop_index(name, table);
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, name, columns) in REPLACED {
            super::index(plan, table, name, columns, false);
        }
        for (table, name, _) in ADDED {
            plan.drop_index(name, table);
        }
    }
}
