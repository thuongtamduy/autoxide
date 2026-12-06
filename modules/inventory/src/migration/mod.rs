//! Migration của module `inventory`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].
//!
//! Mọi bảng là cấp khách hàng: có `tenant_id`, unique và index bắt đầu bằng `tenant_id` (bước 33).
//! Kiểu cột dùng được trên cả SQLite và Postgres: số lượng `big_integer`, tiền `*_minor`
//! (`big_integer`) + mã tiền tệ, JSON trong `text`, không `jsonb`, mảng hay enum của Postgres.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

mod line_releases;
mod restock_alerts;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateStock),
        // Bảng `inventory_events` (transactional outbox) và `inventory_jobs`, định nghĩa ở kernel.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "inventory"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "inventory"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("inventory")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "inventory"),
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "inventory"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("inventory")],
        ),
        Box::new(CreateReservations),
        Box::new(CreateDocuments),
        Box::new(CreateLots),
        Box::new(CreatePurchasing),
        Box::new(CreatePreorders),
        // Báo khi có hàng lại (mục 9): bảng đăng ký, bảng throttle và nonce chống spam của kernel.
        Box::new(restock_alerts::CreateRestockAlerts),
        autoxide_kernel::unstable::throttle::throttle_migration(
            "m0013_create_throttle",
            "inventory",
        ),
        autoxide_kernel::unstable::antispam::antispam_migration(
            "m0014_create_antispam_nonces",
            "inventory",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0015_tenancy_antispam",
            vec![
                autoxide_kernel::unstable::throttle::tenant_table("inventory"),
                autoxide_kernel::unstable::antispam::tenant_table("inventory"),
            ],
        ),
        // Trả riêng phần đặt trước bị huỷ của một đơn (`orders.preorder_cancelled`).
        Box::new(line_releases::CreateLineReleases),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "inventory",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
    ]
}

pub(crate) fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

/// Bảng có khoá chính `id` (UUIDv7 sinh trong ứng dụng) và `tenant_id`.
pub(crate) fn table(name: &str) -> autoxide_kernel::migration::Table {
    autoxide_kernel::migration::Table::new(name)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
}

/// Xoá các bảng `tables` theo thứ tự ngược.
pub(crate) fn drop_all(plan: &mut Plan, tables: &[&str]) {
    for name in tables.iter().rev() {
        plan.drop_table(*name);
    }
}

struct CreateStock;

const STOCK_TABLES: [&str; 3] =
    ["inventory_levels", "inventory_movements", "inventory_adjustments"];

impl autoxide_kernel::migration::Migration for CreateStock {
    fn name(&self) -> &'static str {
        "m0001_create_stock"
    }

    fn up(&self, plan: &mut Plan) {
        // Tồn theo biến thể × kho. `on_hand`, `available` chỉ đổi bằng `rows::adjust`;
        // `reserved` = `on_hand − available`, không lưu.
        let mut levels = table("inventory_levels");
        levels = levels
            .column(schema::uuid("org_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("on_hand"))
            .column(schema::big_integer("available"))
            .column(schema::big_integer("incoming"))
            .column(schema::big_integer_null("reorder_point"))
            .column(schema::boolean("allow_negative"))
            .column(schema::big_integer("average_cost_minor"))
            .column(schema::string_len_null("average_cost_currency", 3))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(levels);
        let t = "inventory_levels";
        index(plan, t, "inventory_levels_key", &["tenant_id", "org_id", "variant_id"], true);
        index(plan, t, "inventory_levels_variant_idx", &["tenant_id", "variant_id"], false);
        // Sổ biến động: CHỈ THÊM, không bao giờ sửa hay xoá (chứng từ kế toán).
        let mut movements = table("inventory_movements");
        movements = movements
            .column(schema::uuid("org_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::uuid("level_id"))
            .column(schema::string_len("kind", 24))
            .column(schema::big_integer("quantity"))
            .column(schema::big_integer_null("unit_cost_minor"))
            .column(schema::string_len_null("unit_cost_currency", 3))
            .column(schema::uuid_null("lot_id"))
            .column(schema::string_len_null("reason_code", 64))
            .column(schema::text("note"))
            .column(schema::string_len("source_type", 32))
            .column(schema::uuid("source_id"))
            .column(schema::uuid_null("actor_id"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(movements);
        let t = "inventory_movements";
        index(plan, t, "inventory_movements_level_idx", &["tenant_id", "level_id", "id"], false);
        index(
            plan,
            t,
            "inventory_movements_source_idx",
            &["tenant_id", "source_type", "source_id"],
            false,
        );
        index(
            plan,
            t,
            "inventory_movements_created_idx",
            &["tenant_id", "created_at", "id"],
            false,
        );
        // Lệnh điều chỉnh tồn: giữ `reference` của người gọi vĩnh viễn (chống trùng).
        let mut adjustments = table("inventory_adjustments");
        adjustments = adjustments
            .column(schema::uuid("org_id"))
            .column(schema::string_len("reference", 100))
            .column(schema::string_len("reference_fingerprint", 64))
            .column(schema::string_len("kind", 16))
            .column(schema::uuid_null("actor_id"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(adjustments);
        index(
            plan,
            "inventory_adjustments",
            "inventory_adjustments_reference_key",
            &["tenant_id", "reference"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &STOCK_TABLES);
    }
}

struct CreateReservations;

const RESERVATION_TABLES: [&str; 6] = [
    "inventory_settings",
    "inventory_sources",
    "inventory_reservations",
    "inventory_reservation_lines",
    "inventory_fulfilments",
    "inventory_restocks",
];

impl autoxide_kernel::migration::Migration for CreateReservations {
    fn name(&self) -> &'static str {
        "m0007_create_reservations"
    }

    fn up(&self, plan: &mut Plan) {
        // Cài đặt theo nút: cách cửa hàng chọn kho, và tỉnh / nhận tại cửa hàng của nút (chép từ
        // event `organizations.public_profile_updated` — module không đọc bảng của `organizations`).
        let mut settings = table("inventory_settings");
        settings = settings
            .column(schema::uuid("org_id"))
            .column(schema::boolean("prefer_nearby"))
            .column(schema::boolean("allow_split"))
            .column(schema::string_len_null("province_code", 16))
            .column(schema::boolean("pickup"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(settings);
        index(plan, "inventory_settings", "inventory_settings_key", &["tenant_id", "org_id"], true);
        // Kho phục vụ một cửa hàng / kênh bán, theo thứ tự ưu tiên.
        let mut sources = table("inventory_sources");
        sources = sources
            .column(schema::uuid("selling_org_id"))
            .column(schema::uuid("warehouse_org_id"))
            .column(schema::integer("priority"))
            .column(schema::boolean("active"));
        plan.create_table(sources);
        index(
            plan,
            "inventory_sources",
            "inventory_sources_key",
            &["tenant_id", "selling_org_id", "warehouse_org_id"],
            true,
        );
        // Chỗ giữ hàng: một đơn một dòng.
        let mut reservations = table("inventory_reservations");
        reservations = reservations
            .column(schema::uuid("order_id"))
            .column(schema::uuid("selling_org_id"))
            .column(schema::string_len("status", 16))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::string_len("fingerprint", 64))
            .column(schema::string_len_null("release_reason", 32))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(reservations);
        let t = "inventory_reservations";
        index(plan, t, "inventory_reservations_order_key", &["tenant_id", "order_id"], true);
        index(
            plan,
            t,
            "inventory_reservations_due_idx",
            &["tenant_id", "status", "expires_at"],
            false,
        );
        // Job hết hạn quét cả database (mọi khách): index không bắt đầu bằng `tenant_id`.
        index(plan, t, "inventory_reservations_sweep_idx", &["status", "expires_at"], false);
        // Phần đã giữ của từng dòng đơn ở một kho. `per_unit`: số đơn vị của biến thể này trong
        // một đơn vị của dòng đơn (thành phần combo; 1 với dòng thường).
        let mut lines = table("inventory_reservation_lines");
        lines = lines
            .column(schema::uuid("reservation_id"))
            .column(schema::string_len("line_key", 100))
            .column(schema::uuid("variant_id"))
            .column(schema::uuid_null("bundle_variant_id"))
            .column(schema::big_integer("per_unit"))
            .column(schema::uuid("level_id"))
            .column(schema::uuid("org_id"))
            .column(schema::big_integer("quantity"))
            .column(schema::big_integer("fulfilled_quantity"))
            .column(schema::big_integer("released_quantity"))
            .column(schema::boolean("backordered"))
            .column(schema::boolean("preordered"));
        plan.create_table(lines);
        let t = "inventory_reservation_lines";
        index(plan, t, "inventory_reservation_lines_idx", &["tenant_id", "reservation_id"], false);
        index(plan, t, "inventory_reservation_lines_level_idx", &["tenant_id", "level_id"], false);
        // Lần xuất kho theo chỗ giữ: chống xuất hai lần cùng `fulfilment_key`.
        let mut fulfilments = table("inventory_fulfilments");
        fulfilments = fulfilments
            .column(schema::uuid("reservation_id"))
            .column(schema::string_len("fulfilment_key", 100))
            .column(schema::string_len("fingerprint", 64))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(fulfilments);
        index(
            plan,
            "inventory_fulfilments",
            "inventory_fulfilments_key",
            &["tenant_id", "reservation_id", "fulfilment_key"],
            true,
        );
        // Lần nhập lại hàng trả về: `reference` vĩnh viễn; dòng không bán lại được chỉ ghi
        // nhận trong `lines` (JSON).
        let mut restocks = table("inventory_restocks");
        restocks = restocks
            .column(schema::string_len("reference", 100))
            .column(schema::string_len("reference_fingerprint", 64))
            .column(schema::uuid_null("order_id"))
            .column(schema::uuid("org_id"))
            .column(schema::text("lines"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(restocks);
        index(
            plan,
            "inventory_restocks",
            "inventory_restocks_reference_key",
            &["tenant_id", "reference"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &RESERVATION_TABLES);
    }
}

struct CreateDocuments;

const DOCUMENT_TABLES: [&str; 4] = [
    "inventory_transfers",
    "inventory_transfer_lines",
    "inventory_counts",
    "inventory_count_lines",
];

impl autoxide_kernel::migration::Migration for CreateDocuments {
    fn name(&self) -> &'static str {
        "m0008_create_transfers_counts"
    }

    fn up(&self, plan: &mut Plan) {
        // Phiếu chuyển kho. Số chứng từ `CK-<năm>-<số>` cấp bằng `numbering` theo khách và năm.
        let mut transfers = table("inventory_transfers");
        transfers = transfers
            .column(schema::string_len("number", 32))
            .column(schema::uuid("from_org_id"))
            .column(schema::uuid("to_org_id"))
            .column(schema::string_len("status", 24))
            .column(schema::timestamp_with_time_zone_null("shipped_at"))
            .column(schema::string_len_null("reference", 100))
            .column(schema::text("note"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(transfers);
        let t = "inventory_transfers";
        index(plan, t, "inventory_transfers_number_key", &["tenant_id", "number"], true);
        index(plan, t, "inventory_transfers_to_idx", &["tenant_id", "to_org_id", "status"], false);
        index(
            plan,
            t,
            "inventory_transfers_from_idx",
            &["tenant_id", "from_org_id", "status"],
            false,
        );
        // Dòng chuyển: giá vốn ở kho đi lúc gửi, để kho đến tính giá vốn bình quân.
        let mut lines = table("inventory_transfer_lines");
        lines = lines
            .column(schema::uuid("transfer_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("quantity"))
            .column(schema::big_integer("received_quantity"))
            .column(schema::big_integer_null("unit_cost_minor"))
            .column(schema::string_len_null("unit_cost_currency", 3));
        plan.create_table(lines);
        index(
            plan,
            "inventory_transfer_lines",
            "inventory_transfer_lines_idx",
            &["tenant_id", "transfer_id"],
            false,
        );
        // Phiếu kiểm kê (`KK-<năm>-<số>`).
        let mut counts = table("inventory_counts");
        counts = counts
            .column(schema::string_len("number", 32))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("status", 16))
            .column(schema::text("note"))
            .column(schema::timestamp_with_time_zone_null("applied_at"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(counts);
        let t = "inventory_counts";
        index(plan, t, "inventory_counts_number_key", &["tenant_id", "number"], true);
        index(plan, t, "inventory_counts_org_idx", &["tenant_id", "org_id", "status"], false);
        // Số đếm: `expected_at_count` = `on_hand` lúc đếm dòng đó (kiểm kê khi đang bán).
        let mut count_lines = table("inventory_count_lines");
        count_lines = count_lines
            .column(schema::uuid("count_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("counted"))
            .column(schema::big_integer("expected_at_count"))
            .column(schema::timestamp_with_time_zone("counted_at"))
            .column(schema::string_len_null("reason_code", 64));
        plan.create_table(count_lines);
        index(
            plan,
            "inventory_count_lines",
            "inventory_count_lines_key",
            &["tenant_id", "count_id", "variant_id"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &DOCUMENT_TABLES);
    }
}

struct CreateLots;

impl autoxide_kernel::migration::Migration for CreateLots {
    fn name(&self) -> &'static str {
        "m0009_create_lots_serials"
    }

    fn up(&self, plan: &mut Plan) {
        // Lô của một dòng tồn. `expiry_state` không lưu: tính lúc đọc từ `expires_on`.
        let mut lots = table("inventory_lots");
        lots = lots
            .column(schema::uuid("level_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::string_len("lot_code", 64))
            .column(schema::date_null("expires_on"))
            .column(schema::big_integer("on_hand"))
            .column(schema::timestamp_with_time_zone("received_at"));
        plan.create_table(lots);
        let t = "inventory_lots";
        index(plan, t, "inventory_lots_key", &["tenant_id", "level_id", "lot_code"], true);
        index(
            plan,
            t,
            "inventory_lots_expiry_idx",
            &["tenant_id", "level_id", "expires_on"],
            false,
        );
        index(plan, t, "inventory_lots_org_idx", &["tenant_id", "org_id", "expires_on"], false);
        // Job hằng ngày quét lô quá hạn của cả database.
        index(plan, t, "inventory_lots_sweep_idx", &["expires_on", "on_hand"], false);
        let mut serials = table("inventory_serials");
        serials = serials
            .column(schema::uuid("variant_id"))
            .column(schema::string_len("serial", 100))
            .column(schema::uuid_null("org_id"))
            .column(schema::string_len("status", 16))
            .column(schema::uuid_null("order_id"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(serials);
        index(
            plan,
            "inventory_serials",
            "inventory_serials_key",
            &["tenant_id", "variant_id", "serial"],
            true,
        );
        index(
            plan,
            "inventory_serials",
            "inventory_serials_org_idx",
            &["tenant_id", "org_id", "status"],
            false,
        );
        // Lô và serial đang đi đường của dòng chuyển kho (JSON), để kho nhận ghi lại đúng lô / serial.
        for column in ["lots", "serials"] {
            plan.alter_table(
                Alter::table("inventory_transfer_lines")
                    .add_column(schema::text(column).default("[]")),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["serials", "lots"] {
            plan.alter_table(Alter::table("inventory_transfer_lines").drop_column(column));
        }
        drop_all(plan, &["inventory_lots", "inventory_serials"]);
    }
}

struct CreatePurchasing;

const PURCHASING_TABLES: [&str; 7] = [
    "inventory_suppliers",
    "inventory_purchase_orders",
    "inventory_purchase_order_lines",
    "inventory_receipts",
    "inventory_receipt_lines",
    "inventory_supplier_returns",
    "inventory_supplier_return_lines",
];

/// Cột ghi sổ cái của phiếu.
fn ledger_columns(table: autoxide_kernel::migration::Table) -> autoxide_kernel::migration::Table {
    table
        .column(schema::string_len("ledger_status", 16))
        .column(schema::uuid_null("ledger_entry_id"))
        .column(schema::timestamp_with_time_zone_null("ledger_posted_at"))
        .column(schema::string_len_null("ledger_error_code", 100))
}

impl autoxide_kernel::migration::Migration for CreatePurchasing {
    fn name(&self) -> &'static str {
        "m0010_create_purchasing"
    }

    fn up(&self, plan: &mut Plan) {
        // Nhà cung cấp, thuộc một nút (đơn vị mua hàng — sổ cái ghi công nợ ở nút đó).
        let mut suppliers = table("inventory_suppliers");
        suppliers = suppliers
            .column(schema::uuid("org_id"))
            .column(schema::string_len("code", 64))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("name_key", 200))
            .column(schema::string_len_null("tax_code", 20))
            .column(schema::string_len_null("contact_name", 200))
            .column(schema::string_len_null("phone", 32))
            .column(schema::string_len_null("email", 254))
            .column(schema::text_null("address"))
            .column(schema::integer("payment_terms_days"))
            .column(schema::string_len("currency", 3))
            .column(schema::boolean("active"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(suppliers);
        let t = "inventory_suppliers";
        index(plan, t, "inventory_suppliers_code_key", &["tenant_id", "code"], true);
        index(plan, t, "inventory_suppliers_org_idx", &["tenant_id", "org_id", "name_key"], false);
        // Đơn đặt hàng nhà cung cấp (`PO-…`).
        let mut orders = table("inventory_purchase_orders");
        orders = orders
            .column(schema::string_len("number", 32))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("supplier_id"))
            .column(schema::string_len("status", 24))
            .column(schema::date_null("expected_on"))
            .column(schema::big_integer("total_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::text("note"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(orders);
        let t = "inventory_purchase_orders";
        index(plan, t, "inventory_purchase_orders_number_key", &["tenant_id", "number"], true);
        index(
            plan,
            t,
            "inventory_purchase_orders_supplier_idx",
            &["tenant_id", "supplier_id", "status"],
            false,
        );
        let mut order_lines = table("inventory_purchase_order_lines");
        order_lines = order_lines
            .column(schema::uuid("purchase_order_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("quantity"))
            .column(schema::big_integer("received_quantity"))
            .column(schema::big_integer("unit_cost_minor"))
            .column(schema::string_len("unit_cost_currency", 3));
        plan.create_table(order_lines);
        index(
            plan,
            "inventory_purchase_order_lines",
            "inventory_purchase_order_lines_idx",
            &["tenant_id", "purchase_order_id"],
            false,
        );
        // Phiếu nhập (`PN-…`): `reference` vĩnh viễn.
        let mut receipts = table("inventory_receipts");
        receipts = receipts
            .column(schema::string_len("number", 32))
            .column(schema::uuid("org_id"))
            .column(schema::uuid_null("supplier_id"))
            .column(schema::uuid_null("purchase_order_id"))
            .column(schema::string_len("reference", 100))
            .column(schema::string_len("reference_fingerprint", 64))
            .column(schema::timestamp_with_time_zone("posted_at"))
            .column(schema::big_integer("total_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::uuid_null("created_by"));
        receipts = ledger_columns(receipts);
        plan.create_table(receipts);
        let t = "inventory_receipts";
        index(plan, t, "inventory_receipts_number_key", &["tenant_id", "number"], true);
        index(plan, t, "inventory_receipts_reference_key", &["tenant_id", "reference"], true);
        index(plan, t, "inventory_receipts_supplier_idx", &["tenant_id", "supplier_id"], false);
        let mut receipt_lines = table("inventory_receipt_lines");
        receipt_lines = receipt_lines
            .column(schema::uuid("receipt_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("quantity"))
            .column(schema::big_integer("unit_cost_minor"))
            .column(schema::string_len("unit_cost_currency", 3))
            .column(schema::string_len_null("lot_code", 64))
            .column(schema::date_null("expires_on"))
            .column(schema::text("serials"));
        plan.create_table(receipt_lines);
        index(
            plan,
            "inventory_receipt_lines",
            "inventory_receipt_lines_idx",
            &["tenant_id", "receipt_id"],
            false,
        );
        // Trả hàng nhà cung cấp (`TH-…`).
        let mut returns = table("inventory_supplier_returns");
        returns = returns
            .column(schema::string_len("number", 32))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("supplier_id"))
            .column(schema::uuid_null("receipt_id"))
            .column(schema::string_len("reference", 100))
            .column(schema::string_len("reference_fingerprint", 64))
            .column(schema::timestamp_with_time_zone("posted_at"))
            .column(schema::big_integer("total_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::uuid_null("created_by"));
        returns = ledger_columns(returns);
        plan.create_table(returns);
        let t = "inventory_supplier_returns";
        index(plan, t, "inventory_supplier_returns_number_key", &["tenant_id", "number"], true);
        index(
            plan,
            t,
            "inventory_supplier_returns_reference_key",
            &["tenant_id", "reference"],
            true,
        );
        let mut return_lines = table("inventory_supplier_return_lines");
        return_lines = return_lines
            .column(schema::uuid("supplier_return_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("quantity"))
            .column(schema::big_integer("unit_cost_minor"))
            .column(schema::string_len("unit_cost_currency", 3))
            .column(schema::string_len_null("lot_code", 64))
            .column(schema::text("serials"));
        plan.create_table(return_lines);
        index(
            plan,
            "inventory_supplier_return_lines",
            "inventory_supplier_return_lines_idx",
            &["tenant_id", "supplier_return_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &PURCHASING_TABLES);
    }
}

struct CreatePreorders;

impl autoxide_kernel::migration::Migration for CreatePreorders {
    fn name(&self) -> &'static str {
        "m0011_create_preorders"
    }

    fn up(&self, plan: &mut Plan) {
        // Suất đặt trước theo biến thể. `preorder_limit` chép từ `catalog` mỗi lần giữ.
        let mut counters = table("inventory_preorder_counters");
        counters = counters
            .column(schema::uuid("variant_id"))
            .column(schema::big_integer("reserved"))
            .column(schema::big_integer("preorder_limit"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(counters);
        index(
            plan,
            "inventory_preorder_counters",
            "inventory_preorder_counters_key",
            &["tenant_id", "variant_id"],
            true,
        );
        plan.alter_table(
            Alter::table("inventory_reservation_lines")
                .add_column(schema::big_integer("allocated_quantity").default(0)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("inventory_reservation_lines").drop_column("allocated_quantity"),
        );
        drop_all(plan, &["inventory_preorder_counters"]);
    }
}
