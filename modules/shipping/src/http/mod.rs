//! Endpoint REST của module `shipping`, dưới `/api/v1/shipping`. Handler chỉ: lấy dữ liệu vào →
//! gọi service → trả envelope.

pub(crate) mod addresses;
mod calendars;
mod carriers;
pub(crate) mod cod;
pub(crate) mod quote;
mod settings;
pub(crate) mod shipments;

use std::sync::Arc;

use autoxide_kernel::http::Routes;
use autoxide_kernel::routes;

use crate::service::ShippingService;

pub(crate) fn routes(service: Arc<ShippingService>) -> Routes {
    routes![
        addresses::list_my_addresses,
        addresses::create_my_address,
        addresses::get_my_address,
        addresses::update_my_address,
        addresses::delete_my_address,
        addresses::set_my_default_address,
        addresses::list_buyer_addresses,
        settings::list_zones,
        settings::create_zone,
        settings::get_zone,
        settings::update_zone,
        settings::delete_zone,
        settings::set_zone_regions,
        settings::list_methods,
        settings::create_method,
        settings::get_method,
        settings::update_method,
        settings::delete_method,
        settings::set_method_rates,
        settings::set_method_pickup_points,
        quote::quote,
        carriers::list_accounts,
        carriers::create_account,
        carriers::update_account,
        carriers::test_account,
        carriers::receive_webhook,
        carriers::receive_webhook_for_tenant,
        shipments::list_shipments,
        shipments::create_shipment,
        shipments::get_shipment,
        shipments::book_shipment,
        shipments::cancel_shipment,
        shipments::split_shipment,
        shipments::set_parcels,
        shipments::set_status,
        shipments::get_label,
        cod::import_statement,
        cod::list_statements,
        cod::get_statement,
        cod::list_discrepancies,
        cod::resolve_discrepancy,
        cod::refresh_tracking,
        calendars::list_calendars,
        calendars::create_calendar,
        calendars::get_calendar,
        calendars::update_calendar,
        calendars::set_day,
        calendars::delete_day,
        calendars::estimate,
    ]
    .with_state(service)
}
