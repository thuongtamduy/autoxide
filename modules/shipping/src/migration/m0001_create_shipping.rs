//! Bảng của module `shipping` (bước 44). Mọi bảng là cấp khách hàng: có `tenant_id`, unique và
//! index bắt đầu bằng `tenant_id` (bước 33). Không foreign key sang bảng của module khác — chỉ giữ
//! ID (người mua, nút tổ chức, đơn hàng, biến thể). Kiểu cột chạy được trên cả SQLite và Postgres:
//! tiền `*_minor` (`big_integer`) + mã tiền tệ, cân / kích thước `big_integer`, JSON trong `text`.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{address_columns, index, table};

pub(crate) struct Migration;

/// Mọi bảng, theo thứ tự tạo (xoá theo thứ tự ngược).
const TABLES: &[&str] = &[
    "shipping_addresses",
    "shipping_zones",
    "shipping_zone_regions",
    "shipping_methods",
    "shipping_rates",
    "shipping_calendars",
    "shipping_calendar_days",
    "shipping_pickup_points",
    "shipping_carrier_accounts",
    "shipping_shipments",
    "shipping_parcels",
    "shipping_shipment_items",
    "shipping_tracking_events",
    "shipping_webhook_inbox",
    "shipping_cod_statements",
    "shipping_cod_statement_lines",
    "shipping_cod_discrepancies",
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_shipping"
    }

    fn up(&self, plan: &mut Plan) {
        addresses(plan);
        rates(plan);
        calendars(plan);
        carriers(plan);
        shipments(plan);
        cod(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for name in TABLES.iter().rev() {
            plan.drop_table(*name);
        }
    }
}

/// Sổ địa chỉ người mua.
fn addresses(plan: &mut Plan) {
    let t = "shipping_addresses";
    let mut create = table(t);
    create = create
        .column(schema::uuid("buyer_id"))
        .column(schema::string_len("label", 100))
        .column(schema::string_len("recipient_name", 200))
        .column(schema::string_len("phone", 32));
    create = address_columns(create);
    create = create
        .column(schema::boolean("is_default"))
        // `buyer_id` khi là địa chỉ mặc định, NULL khi không: unique giữ đúng một địa chỉ mặc
        // định mỗi người mua kể cả khi hai lệnh đặt mặc định chạy cùng lúc (NULL không trùng nhau
        // trên cả SQLite và Postgres).
        .column(schema::uuid_null("default_key"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(create);
    index(plan, t, "shipping_addresses_buyer_idx", &["tenant_id", "buyer_id", "id"], false);
    index(plan, t, "shipping_addresses_default_unique", &["tenant_id", "default_key"], true);
}

/// Vùng, phương thức, bậc phí, điểm nhận tại cửa hàng.
fn rates(plan: &mut Plan) {
    let mut create = table("shipping_zones");
    create = create
        .column(schema::uuid("org_id"))
        .column(schema::string_len("name", 200))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(create);
    index(plan, "shipping_zones", "shipping_zones_org_idx", &["tenant_id", "org_id", "id"], false);
    let t = "shipping_zone_regions";
    let mut create = table(t);
    create = create
        .column(schema::uuid("zone_id"))
        .column(schema::string_len("country", 2))
        // NULL = cả nước.
        .column(schema::string_len_null("province_code", 64));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_zone_regions_unique",
        &["tenant_id", "zone_id", "country", "province_code"],
        true,
    );
    index(
        plan,
        t,
        "shipping_zone_regions_province_idx",
        &["tenant_id", "country", "province_code"],
        false,
    );
    let t = "shipping_methods";
    let mut create = table(t);
    create = create
        .column(schema::uuid("org_id"))
        .column(schema::string_len("code", 64))
        .column(schema::string_len("kind", 16))
        // `{locale: tên}`.
        .column(schema::text("names"))
        .column(schema::boolean("active"))
        .column(schema::integer("position"))
        .column(schema::uuid_null("carrier_account_id"))
        .column(schema::string_len_null("service_code", 64))
        .column(schema::big_integer_null("free_over_minor"))
        .column(schema::big_integer("handling_fee_minor"))
        .column(schema::string_len("currency", 3))
        .column(schema::string_len("tax_category", 64))
        .column(schema::integer("volumetric_divisor"))
        .column(schema::big_integer_null("default_item_weight_grams"))
        // Mảng JSON mã quốc gia giao tới, vd `["VN"]`.
        .column(schema::text("countries"))
        .column(schema::small_integer_null("estimated_min_days"))
        .column(schema::small_integer_null("estimated_max_days"))
        .column(schema::uuid_null("calendar_id"))
        .column(schema::integer_null("cutoff_minute"))
        .column(schema::boolean("same_day"))
        .column(schema::small_integer_null("hold_days"))
        // Tự đặt vận đơn với hãng khi nhận yêu cầu giao (mặc định tắt: nhân viên kiểm hàng trước).
        .column(schema::boolean("auto_book"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(create);
    index(plan, t, "shipping_methods_code_unique", &["tenant_id", "org_id", "code"], true);
    let t = "shipping_rates";
    let mut create = table(t);
    create = create
        .column(schema::uuid("method_id"))
        .column(schema::uuid("zone_id"))
        .column(schema::big_integer("min_weight_grams"))
        // NULL = không giới hạn trên.
        .column(schema::big_integer_null("max_weight_grams"))
        .column(schema::big_integer_null("max_side_mm"))
        .column(schema::big_integer("amount_minor"))
        .column(schema::string_len("currency", 3))
        .column(schema::big_integer_null("step_grams"))
        .column(schema::big_integer_null("step_amount_minor"));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_rates_method_idx",
        &["tenant_id", "method_id", "zone_id", "min_weight_grams"],
        false,
    );
    let t = "shipping_pickup_points";
    let mut create = table(t);
    create = create
        .column(schema::uuid("method_id"))
        .column(schema::uuid("org_id"))
        .column(schema::text("instructions"))
        .column(schema::integer("prep_hours"));
    plan.create_table(create);
    index(plan, t, "shipping_pickup_points_unique", &["tenant_id", "method_id", "org_id"], true);
}

/// Lịch giao, ngày nghỉ và giờ chốt riêng.
fn calendars(plan: &mut Plan) {
    let t = "shipping_calendars";
    let mut create = table(t);
    create = create
        .column(schema::uuid("org_id"))
        .column(schema::string_len("name", 200))
        .column(schema::string_len("time_zone", 64))
        // Bit 0 = thứ Hai … bit 6 = Chủ nhật.
        .column(schema::integer("working_weekdays"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(create);
    index(plan, t, "shipping_calendars_org_idx", &["tenant_id", "org_id", "id"], false);
    let t = "shipping_calendar_days";
    let mut create = table(t);
    create = create
        .column(schema::uuid("calendar_id"))
        .column(schema::date("day"))
        // `closed` hay `special_hours`.
        .column(schema::string_len("kind", 16))
        .column(schema::integer_null("cutoff_minute"))
        .column(schema::string_len("note", 300));
    plan.create_table(create);
    index(plan, t, "shipping_calendar_days_unique", &["tenant_id", "calendar_id", "day"], true);
}

/// Tài khoản hãng vận chuyển của khách.
fn carriers(plan: &mut Plan) {
    let t = "shipping_carrier_accounts";
    let mut create = table(t);
    create = create
        .column(schema::uuid("org_id"))
        .column(schema::string_len("carrier_code", 64))
        .column(schema::string_len("name", 200))
        // Thông tin đăng nhập đã mã hoá AEAD (`Sealer` của kernel, khoá theo khách); không bao giờ
        // trả ra API, log hay event.
        .column(schema::text("credentials_sealed"))
        // SHA-256 của token trong đường dẫn webhook.
        .column(schema::string_len("webhook_token_hash", 64))
        .column(schema::text("settings"))
        .column(schema::boolean("sandbox"))
        .column(schema::boolean("active"))
        // `never`, `ok`, `failed`.
        .column(schema::string_len("check_status", 16))
        .column(schema::timestamp_with_time_zone_null("checked_at"))
        .column(schema::string_len_null("check_error_code", 100))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(create);
    index(plan, t, "shipping_carrier_accounts_code_idx", &["tenant_id", "carrier_code"], false);
    index(
        plan,
        t,
        "shipping_carrier_accounts_webhook_unique",
        &["tenant_id", "webhook_token_hash"],
        true,
    );
}

/// Vận đơn, kiện, món, hành trình, webhook nhận nguyên văn.
fn shipments(plan: &mut Plan) {
    let t = "shipping_shipments";
    let mut create = table(t);
    create = create
        .column(schema::uuid("org_id"))
        .column(schema::uuid("origin_org_id"))
        .column(schema::uuid("order_id"))
        .column(schema::string_len("order_number", 64))
        .column(schema::string_len("request_key", 100))
        // SHA-256 của yêu cầu: cùng khoá khác nội dung bị từ chối, không ghi đè.
        .column(schema::string_len("request_fingerprint", 64))
        .column(schema::string_len("direction", 16))
        .column(schema::uuid_null("buyer_id"))
        .column(schema::uuid("method_id"))
        .column(schema::string_len("method_kind", 16))
        .column(schema::uuid_null("carrier_account_id"))
        .column(schema::string_len_null("carrier_code", 64))
        .column(schema::string_len_null("service_code", 64))
        .column(schema::string_len_null("tracking_number", 100))
        .column(schema::string_len("status", 32))
        .column(schema::timestamp_with_time_zone("status_at"))
        .column(schema::string_len("recipient_name", 200))
        .column(schema::string_len("recipient_phone", 32));
    create = address_columns(create);
    create = create
        .column(schema::big_integer("declared_value_minor"))
        .column(schema::big_integer_null("cod_minor"))
        .column(schema::string_len("currency", 3))
        .column(schema::big_integer_null("quoted_fee_minor"))
        .column(schema::big_integer_null("actual_fee_minor"))
        // `none`, `pending`, `collected`, `settled`, `mismatch`.
        .column(schema::string_len("cod_status", 16))
        .column(schema::timestamp_with_time_zone_null("delivered_at"))
        .column(schema::integer("attempts"))
        .column(schema::string_len_null("last_error_code", 100))
        .column(schema::string_len("note", 1000))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_shipments_request_unique",
        &["tenant_id", "order_id", "request_key"],
        true,
    );
    index(
        plan,
        t,
        "shipping_shipments_tracking_unique",
        &["tenant_id", "carrier_code", "tracking_number"],
        true,
    );
    index(plan, t, "shipping_shipments_status_idx", &["tenant_id", "status", "status_at"], false);
    index(
        plan,
        t,
        "shipping_shipments_org_idx",
        &["tenant_id", "org_id", "created_at", "id"],
        false,
    );
    index(plan, t, "shipping_shipments_tracking_idx", &["tenant_id", "tracking_number"], false);
    let t = "shipping_parcels";
    let mut create = table(t);
    create = create
        .column(schema::uuid("shipment_id"))
        .column(schema::integer("position"))
        .column(schema::big_integer("weight_grams"))
        .column(schema::big_integer_null("length_mm"))
        .column(schema::big_integer_null("width_mm"))
        .column(schema::big_integer_null("height_mm"))
        .column(schema::string_len_null("tracking_number", 100));
    plan.create_table(create);
    index(plan, t, "shipping_parcels_shipment_idx", &["tenant_id", "shipment_id"], false);
    let t = "shipping_shipment_items";
    let mut create = table(t);
    create = create
        .column(schema::uuid("shipment_id"))
        .column(schema::uuid_null("parcel_id"))
        .column(schema::string_len("order_line_key", 100))
        .column(schema::uuid("variant_id"))
        .column(schema::string_len("sku", 100))
        .column(schema::string_len("name", 300))
        .column(schema::big_integer("quantity"))
        .column(schema::big_integer_null("weight_grams"))
        .column(schema::big_integer_null("length_mm"))
        .column(schema::big_integer_null("width_mm"))
        .column(schema::big_integer_null("height_mm"));
    plan.create_table(create);
    index(plan, t, "shipping_shipment_items_shipment_idx", &["tenant_id", "shipment_id"], false);
    // Chỉ thêm, không sửa.
    let t = "shipping_tracking_events";
    let mut create = table(t);
    create = create
        .column(schema::uuid("shipment_id"))
        // `carrier`, `staff`, `system`.
        .column(schema::string_len("source", 16))
        .column(schema::string_len("event_key", 200))
        .column(schema::string_len("status", 32))
        .column(schema::string_len("carrier_status", 200))
        .column(schema::timestamp_with_time_zone("occurred_at"))
        .column(schema::string_len("note", 1000))
        .column(schema::timestamp_with_time_zone("created_at"));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_tracking_events_unique",
        &["tenant_id", "shipment_id", "event_key"],
        true,
    );
    index(
        plan,
        t,
        "shipping_tracking_events_time_idx",
        &["tenant_id", "shipment_id", "occurred_at"],
        false,
    );
    let t = "shipping_webhook_inbox";
    let mut create = table(t);
    create = create
        .column(schema::uuid("carrier_account_id"))
        .column(schema::timestamp_with_time_zone("received_at"))
        // Header đã bỏ các header bí mật (JSON).
        .column(schema::text("headers"))
        .column(schema::text("body"))
        // `received`, `processed`, `failed`.
        .column(schema::string_len("status", 16))
        .column(schema::string_len_null("error", 500));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_webhook_inbox_status_idx",
        &["tenant_id", "status", "received_at"],
        false,
    );
}

/// Đối soát tiền thu hộ (COD).
fn cod(plan: &mut Plan) {
    let t = "shipping_cod_statements";
    let mut create = table(t);
    create = create
        .column(schema::uuid("carrier_account_id"))
        .column(schema::string_len("statement_reference", 100))
        // SHA-256 của nội dung: nhập lại cùng nội dung không nhân đôi, khác nội dung bị từ chối.
        .column(schema::string_len("content_hash", 64))
        .column(schema::date("period_from"))
        .column(schema::date("period_to"))
        .column(schema::big_integer("total_cod_minor"))
        .column(schema::big_integer("total_fee_minor"))
        .column(schema::big_integer("net_paid_minor"))
        .column(schema::string_len("currency", 3))
        // `imported`, `reconciled`, `has_mismatch`.
        .column(schema::string_len("status", 16))
        .column(schema::uuid_null("imported_by"))
        .column(schema::timestamp_with_time_zone("imported_at"));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_cod_statements_reference_unique",
        &["tenant_id", "carrier_account_id", "statement_reference"],
        true,
    );
    let t = "shipping_cod_statement_lines";
    let mut create = table(t);
    create = create
        .column(schema::uuid("statement_id"))
        .column(schema::integer("position"))
        .column(schema::string_len("tracking_number", 100))
        .column(schema::big_integer("cod_minor"))
        .column(schema::big_integer("fee_minor"))
        .column(schema::uuid_null("shipment_id"))
        // `matched`, `amount_mismatch`, `unknown_tracking`, `not_delivered`.
        .column(schema::string_len("match", 32));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_cod_statement_lines_statement_idx",
        &["tenant_id", "statement_id"],
        false,
    );
    let t = "shipping_cod_discrepancies";
    let mut create = table(t);
    create = create
        // Chống trùng: `line:<id>` hay `overdue:<vận đơn>`.
        .column(schema::string_len("discrepancy_key", 100))
        .column(schema::uuid_null("statement_line_id"))
        .column(schema::uuid_null("shipment_id"))
        // `amount_mismatch`, `unknown_tracking`, `not_delivered`, `overdue`.
        .column(schema::string_len("kind", 32))
        .column(schema::big_integer("expected_minor"))
        .column(schema::big_integer("reported_minor"))
        .column(schema::string_len("currency", 3))
        // `open`, `resolved`.
        .column(schema::string_len("status", 16))
        .column(schema::string_len_null("resolution_code", 64))
        .column(schema::string_len("resolution_note", 1000))
        .column(schema::uuid_null("resolved_by"))
        .column(schema::timestamp_with_time_zone_null("resolved_at"))
        .column(schema::timestamp_with_time_zone("created_at"));
    plan.create_table(create);
    index(
        plan,
        t,
        "shipping_cod_discrepancies_key_unique",
        &["tenant_id", "discrepancy_key"],
        true,
    );
    index(plan, t, "shipping_cod_discrepancies_status_idx", &["tenant_id", "status", "id"], false);
}
