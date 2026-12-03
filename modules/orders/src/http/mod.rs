//! Endpoint REST của module `orders`, dưới `/api/v1/orders`. Handler chỉ: lấy dữ liệu vào → gọi
//! service → trả envelope. Người mua đăng nhập (bearer) hay vãng lai (`Cart-Token`, token xem
//! đơn); nhân viên theo permission ở nút.

mod carts;
pub(crate) mod dto;
mod guests;
pub(crate) mod invoices;
pub(crate) mod lifecycle;
mod orders;
mod pickups;
mod pos;
mod replay;
pub(crate) mod returns;
pub(crate) mod reviews;
mod risk;
pub(crate) mod warranty;

use std::sync::Arc;

use autoxide_kernel::http::Routes;
use autoxide_kernel::routes;

use crate::service::OrdersService;

pub(crate) fn routes(service: Arc<OrdersService>) -> Routes {
    routes![
        carts::list_carts,
        carts::create_cart,
        carts::get_cart,
        carts::set_line,
        carts::set_codes,
        carts::set_vouchers,
        carts::set_delivery,
        carts::set_payment_method,
        carts::set_attribution,
        carts::cart_promotions,
        carts::merge_cart,
        orders::checkout,
        orders::public_payment,
        orders::my_orders,
        orders::my_order,
        orders::list_orders,
        orders::get_order,
        lifecycle::transition,
        lifecycle::cancel_mine,
        lifecycle::request_shipment,
        lifecycle::payment_link,
        lifecycle::pay_balance,
        lifecycle::guest_payment_link,
        lifecycle::my_payment_link,
        pickups::ready,
        pickups::handover,
        returns::request_return,
        returns::preview_return,
        returns::my_return,
        returns::list_returns,
        returns::get_return,
        returns::transition_return,
        returns::refund_order,
        returns::order_refunds,
        guests::lookup,
        guests::confirm_lookup,
        guests::get_guest_order,
        guests::cancel_guest_order,
        guests::send_address_code,
        guests::change_address,
        guests::guest_support,
        guests::my_order_support,
        guests::claim,
        invoices::request_invoice,
        invoices::request_my_invoice,
        invoices::my_documents,
        invoices::guest_documents,
        invoices::print_my_document,
        invoices::print_guest_document,
        pos::open_shift,
        pos::close_shift,
        pos::approve_shift,
        pos::quote,
        pos::sell,
        pos::catalog,
        reviews::create_review,
        reviews::edit_review,
        reviews::public_reviews,
        reviews::review_stats,
        reviews::vote_helpful,
        reviews::unvote_helpful,
        reviews::staff_reviews,
        reviews::count_reviews,
        reviews::moderate,
        reviews::reply,
        reviews::request_summary,
        reviews::approve_summary,
        reviews::reject_summary,
        risk::buyer_risk,
        risk::list_rules,
        risk::create_rule,
        risk::end_rule,
        risk::list_blocks,
        risk::create_block,
        risk::lift_block,
        risk::sales_report,
        warranty::record_serials,
        warranty::find_warranties,
        warranty::my_warranties,
        warranty::create_claim,
        warranty::transition_claim,
    ]
    .with_state(service)
}
