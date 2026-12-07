//! Index cho hai câu quét mọi khách của lịch (không có `tenant_id` đứng đầu nên index theo khách không dùng được):
//! vận đơn đứng yên quá hạn theo trạng thái (`shipping.reconcile_bookings` mỗi 5 phút, `shipping.poll_tracking`
//! mỗi 30 phút) và webhook của hãng quá hạn giữ (`shipping.cleanup_webhook_inbox`). Không có thì mỗi lượt quét cả
//! bảng. Thêm index tìm kiện theo mã vận đơn của hãng: mỗi cập nhật webhook không khớp mã của vận đơn (mã của một
//! kiện, hay mã lạ) từng quét mọi kiện của khách.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const DUE: &str = "shipping_shipments_due_sweep_idx";
const INBOX: &str = "shipping_webhook_inbox_sweep_idx";
const PARCEL: &str = "shipping_parcels_tracking_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_sweep_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(Index::new(DUE).on("shipping_shipments", ["status", "status_at"]));
        plan.create_index(Index::new(INBOX).on("shipping_webhook_inbox", ["received_at"]));
        plan.create_index(
            Index::new(PARCEL).on("shipping_parcels", ["tenant_id", "tracking_number"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(PARCEL, "shipping_parcels");
        plan.drop_index(INBOX, "shipping_webhook_inbox");
        plan.drop_index(DUE, "shipping_shipments");
    }
}
