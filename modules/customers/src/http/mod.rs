//! Endpoint REST của module `customers`, dưới `/api/v1/customers`. Handler chỉ: lấy dữ liệu vào → gọi
//! service → trả envelope. Ba nhóm: nhân viên (hồ sơ, theo permission ở nút), nhóm khách
//! (`/groups`), người mua (`/me`, chỉ hồ sơ của mình).

mod engagement;
mod groups;
mod loyalty;
mod me;
mod staff;
mod stored_value;
pub(crate) mod views;
mod wishlist_alerts;

use std::sync::Arc;

use autoxide_kernel::http::Routes;
use autoxide_kernel::routes;

use crate::service::CustomersService;

pub(crate) fn routes(service: Arc<CustomersService>) -> Routes {
    routes![
        staff::list_customers,
        staff::register_customer,
        staff::get_customer,
        staff::update_customer,
        staff::reveal_contact,
        staff::list_customer_orders,
        groups::list_groups,
        groups::create_group,
        groups::get_group,
        groups::update_group,
        groups::delete_group,
        groups::preview_group,
        groups::add_member,
        groups::remove_member,
        me::get_me,
        me::update_me,
        me::list_my_orders,
        loyalty::list_rules,
        loyalty::create_rule,
        loyalty::list_tiers,
        loyalty::create_tier,
        loyalty::list_rewards,
        loyalty::create_reward,
        loyalty::set_reward,
        loyalty::get_points,
        loyalty::list_points_entries,
        loyalty::adjust_points,
        loyalty::get_my_points,
        loyalty::list_my_rewards,
        loyalty::redeem_voucher,
        engagement::list_wishlist,
        engagement::add_wishlist,
        engagement::merge_wishlist,
        wishlist_alerts::get_wishlist_alerts,
        wishlist_alerts::set_wishlist_alerts,
        engagement::remove_wishlist,
        engagement::list_views,
        engagement::record_view,
        engagement::my_referral,
        engagement::apply_referral,
        engagement::list_reminder_rules,
        engagement::create_reminder_rule,
        engagement::list_referral_rules,
        engagement::create_referral_rule,
        stored_value::issue_gift_card,
        stored_value::get_gift_card,
        stored_value::lookup_gift_card,
        stored_value::void_gift_card,
        stored_value::adjust_store_credit,
        stored_value::my_gift_cards,
        stored_value::attach_gift_card,
        stored_value::my_store_credit,
    ]
    .with_state(service)
}
