//! Bảng `shipping_…` (lớp `db` của kernel) — mọi bảng là cấp khách hàng
//! (`tenant_id`). Chỉ dùng trong module này.

use autoxide_kernel::db::{Record, RecordInfo, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_addresses", scope = tenant)]
pub(crate) struct AddressRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub buyer_id: Uuid,
    pub label: String,
    pub recipient_name: String,
    pub phone: String,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
    pub postal_code: Option<String>,
    pub is_default: bool,
    pub default_key: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_zones", scope = tenant)]
pub(crate) struct ZoneRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_zone_regions", scope = tenant)]
pub(crate) struct ZoneRegionRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub zone_id: Uuid,
    pub country: String,
    /// `None` = cả nước.
    pub province_code: Option<String>,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_methods", scope = tenant)]
pub(crate) struct MethodRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub code: String,
    pub kind: String,
    pub names: String,
    pub active: bool,
    pub position: i32,
    pub carrier_account_id: Option<Uuid>,
    pub service_code: Option<String>,
    pub free_over_minor: Option<i64>,
    pub handling_fee_minor: i64,
    pub currency: String,
    pub tax_category: String,
    pub volumetric_divisor: i32,
    pub default_item_weight_grams: Option<i64>,
    pub countries: String,
    pub estimated_min_days: Option<i16>,
    pub estimated_max_days: Option<i16>,
    pub calendar_id: Option<Uuid>,
    pub cutoff_minute: Option<i32>,
    pub same_day: bool,
    pub hold_days: Option<i16>,
    pub auto_book: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_rates", scope = tenant)]
pub(crate) struct RateRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub method_id: Uuid,
    pub zone_id: Uuid,
    pub min_weight_grams: i64,
    /// `None` = không giới hạn trên.
    pub max_weight_grams: Option<i64>,
    pub max_side_mm: Option<i64>,
    pub amount_minor: i64,
    pub currency: String,
    pub step_grams: Option<i64>,
    pub step_amount_minor: Option<i64>,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_pickup_points", scope = tenant)]
pub(crate) struct PickupPointRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub method_id: Uuid,
    pub org_id: Uuid,
    pub instructions: String,
    pub prep_hours: i32,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_carrier_accounts", scope = tenant)]
pub(crate) struct CarrierAccountRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub carrier_code: String,
    pub name: String,
    pub credentials_sealed: String,
    pub webhook_token_hash: String,
    pub settings: String,
    /// `production` or `sandbox`.
    pub environment: String,
    pub active: bool,
    pub check_status: String,
    pub checked_at: Option<Timestamp>,
    pub check_error_code: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_shipments", scope = tenant)]
pub(crate) struct ShipmentRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub origin_org_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub request_key: String,
    pub request_fingerprint: String,
    pub direction: String,
    pub buyer_id: Option<Uuid>,
    pub method_id: Uuid,
    pub method_kind: String,
    pub carrier_account_id: Option<Uuid>,
    pub carrier_code: Option<String>,
    pub service_code: Option<String>,
    pub tracking_number: Option<String>,
    pub status: String,
    pub status_at: Timestamp,
    pub recipient_name: String,
    pub recipient_phone: String,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
    pub postal_code: Option<String>,
    pub declared_value_minor: i64,
    pub cod_minor: Option<i64>,
    pub currency: String,
    pub quoted_fee_minor: Option<i64>,
    pub actual_fee_minor: Option<i64>,
    pub cod_status: String,
    pub delivered_at: Option<Timestamp>,
    pub attempts: i32,
    pub last_error_code: Option<String>,
    pub note: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_parcels", scope = tenant)]
pub(crate) struct ParcelRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub shipment_id: Uuid,
    pub position: i32,
    pub weight_grams: i64,
    pub length_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub height_mm: Option<i64>,
    pub tracking_number: Option<String>,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_shipment_items", scope = tenant)]
pub(crate) struct ShipmentItemRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub shipment_id: Uuid,
    pub parcel_id: Option<Uuid>,
    pub order_line_key: String,
    pub variant_id: Uuid,
    pub sku: String,
    pub name: String,
    pub quantity: i64,
    pub weight_grams: Option<i64>,
    pub length_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub height_mm: Option<i64>,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_tracking_events", scope = tenant)]
pub(crate) struct TrackingEventRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub shipment_id: Uuid,
    pub source: String,
    pub event_key: String,
    pub status: String,
    pub carrier_status: String,
    pub occurred_at: Timestamp,
    pub note: String,
    pub created_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_webhook_inbox", scope = tenant)]
pub(crate) struct WebhookInboxRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub carrier_account_id: Uuid,
    pub received_at: Timestamp,
    pub headers: String,
    pub body: String,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_cod_statements", scope = tenant)]
pub(crate) struct CodStatementRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub carrier_account_id: Uuid,
    pub statement_reference: String,
    pub content_hash: String,
    pub period_from: Date,
    pub period_to: Date,
    pub total_cod_minor: i64,
    pub total_fee_minor: i64,
    pub net_paid_minor: i64,
    pub currency: String,
    pub status: String,
    pub imported_by: Option<Uuid>,
    pub imported_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_cod_statement_lines", scope = tenant)]
pub(crate) struct CodStatementLineRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub statement_id: Uuid,
    pub position: i32,
    pub tracking_number: String,
    pub cod_minor: i64,
    pub fee_minor: i64,
    pub shipment_id: Option<Uuid>,
    /// Cột `match`: `matched`, `amount_mismatch`, `unknown_tracking`, `not_delivered`.
    pub r#match: String,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_cod_discrepancies", scope = tenant)]
pub(crate) struct CodDiscrepancyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub discrepancy_key: String,
    pub statement_line_id: Option<Uuid>,
    pub shipment_id: Option<Uuid>,
    pub kind: String,
    pub expected_minor: i64,
    pub reported_minor: i64,
    pub currency: String,
    pub status: String,
    pub resolution_code: Option<String>,
    pub resolution_note: String,
    pub resolved_by: Option<Uuid>,
    pub resolved_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_calendars", scope = tenant)]
pub(crate) struct CalendarRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    pub time_zone: String,
    /// Bit 0 = thứ Hai … bit 6 = Chủ nhật.
    pub working_weekdays: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_calendar_days", scope = tenant)]
pub(crate) struct CalendarDayRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub calendar_id: Uuid,
    pub day: Date,
    pub kind: String,
    pub cutoff_minute: Option<i32>,
    pub note: String,
}

/// Mọi record của module, cho `Manifest::records` (kernel kiểm với schema thật lúc khởi động).
pub(crate) fn records() -> Vec<RecordInfo> {
    vec![
        RecordInfo::of::<AddressRow>(),
        RecordInfo::of::<ZoneRow>(),
        RecordInfo::of::<ZoneRegionRow>(),
        RecordInfo::of::<MethodRow>(),
        RecordInfo::of::<RateRow>(),
        RecordInfo::of::<PickupPointRow>(),
        RecordInfo::of::<CarrierAccountRow>(),
        RecordInfo::of::<ShipmentRow>(),
        RecordInfo::of::<ParcelRow>(),
        RecordInfo::of::<ShipmentItemRow>(),
        RecordInfo::of::<TrackingEventRow>(),
        RecordInfo::of::<WebhookInboxRow>(),
        RecordInfo::of::<CodStatementRow>(),
        RecordInfo::of::<CodStatementLineRow>(),
        RecordInfo::of::<CodDiscrepancyRow>(),
        RecordInfo::of::<CalendarRow>(),
        RecordInfo::of::<CalendarDayRow>(),
    ]
}
