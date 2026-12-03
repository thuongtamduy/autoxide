//! Migration của module `orders`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm file mới và
//! một dòng vào cuối [`all`].

mod m0005_carts;
mod m0006_orders;
mod m0007_returns;
mod m0008_pickups;
mod m0009_preorders;
mod m0010_guests;
mod m0013_invoices_pos;
mod m0014_reviews_risk;
mod m0015_warranty_fields;
mod m0016_advance;
mod m0017_list_indexes;
mod m0018_refund_resend;
mod m0019_line_tax_not_declared;

use autoxide_kernel::migration::prelude::*;

pub(crate) fn all() -> Vec<Box<dyn MigrationTrait>> {
    vec![
        // Bảng `orders_events` (transactional outbox) và `orders_jobs`, định nghĩa ở kernel.
        autoxide_kernel::event::outbox_migration("m0001_create_events", "orders"),
        autoxide_kernel::event::outbox_actor_migration("m0002_add_event_actor", "orders"),
        autoxide_kernel::job::jobs_migration("m0003_create_jobs", "orders"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_helpers",
            vec![
                autoxide_kernel::event::tenant_table("orders"),
                autoxide_kernel::job::tenant_table("orders"),
            ],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "orders"),
        // Giỏ hàng và dòng giỏ (mục 2).
        Box::new(m0005_carts::Migration),
        // Lượt đặt, đơn, dòng, thuế, lịch sử, khoản thanh toán, hoãn hoàn tất (mục 3).
        Box::new(m0006_orders::Migration),
        // Hoàn tiền và đổi trả (mục 6).
        Box::new(m0007_returns::Migration),
        // Nhận tại cửa hàng (mục 5).
        Box::new(m0008_pickups::Migration),
        // Hàng đặt trước, giao nhiều lần (mục 5).
        Box::new(m0009_preorders::Migration),
        // Mua không cần tài khoản: mã một lần, token xem đơn, chống trùng thao tác vãng lai (mục 8).
        Box::new(m0010_guests::Migration),
        // Bảng `orders_throttle`: giới hạn tra đơn theo (số đơn, số điện thoại) và theo IP băm.
        autoxide_kernel::throttle::throttle_migration("m0011_create_throttle", "orders"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0012_tenancy_throttle",
            vec![autoxide_kernel::throttle::tenant_table("orders")],
        ),
        // Hoá đơn điện tử của đơn, ca và lượt bán tại quầy (mục 7, 9).
        Box::new(m0013_invoices_pos::Migration),
        // Đánh giá, phiếu hữu ích, tóm tắt AI; chống bom hàng COD (mục 10, 11, 13).
        Box::new(m0014_reviews_risk::Migration),
        // Ô người mua nhập, trả góp, serial, bảo hành (mục 14, 16).
        Box::new(m0015_warranty_fields::Migration),
        Box::new(m0016_advance::Migration),
        // Index cho danh sách có phân trang (bước 70 P9 mục 3).
        Box::new(m0017_list_indexes::Migration),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "orders",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // Gửi lại lượt hoàn an toàn: hạn nhận việc gửi, index cho job `orders.resend_refunds`.
        Box::new(m0018_refund_resend::Migration),
        // Thuế dòng "không kê khai, tính nộp" (nông sản thô bán cho doanh nghiệp).
        Box::new(m0019_line_tax_not_declared::Migration),
    ]
}

/// Tạo index `name` trên `table`.
pub(crate) async fn index(
    manager: &SchemaManager<'_>,
    table: &str,
    name: &str,
    columns: &[&str],
    unique: bool,
) -> Result<(), DbErr> {
    let mut index = Index::create();
    index.name(name).table(Alias::new(table));
    if unique {
        index.unique();
    }
    for column in columns {
        index.col(Alias::new(*column));
    }
    manager.create_index(index.to_owned()).await
}
