//! Endpoint REST của module `support`, dưới `/api/v1/support`. Handler chỉ: lấy dữ liệu vào → gọi
//! service → trả envelope. Ba nhóm: nhân viên (`/tickets`, theo permission ở nút), người mua có tài
//! khoản (`/me/…`, chỉ phiếu của mình), khách vãng lai (`/public/…`, bằng token phiếu).

pub(crate) mod ai;
pub(crate) mod auto;
pub(crate) mod extras;
mod me;
mod policy;
mod public;
mod settings;
mod staff;
pub(crate) mod views;

use std::sync::Arc;

use autoxide_kernel::http::Routes;
use autoxide_kernel::routes;

use crate::service::SupportService;

pub(crate) fn routes(service: Arc<SupportService>) -> Routes {
    routes![
        staff::list_tickets,
        staff::create_ticket,
        staff::get_ticket,
        staff::update_ticket,
        staff::add_message,
        staff::hide_message,
        me::list_my_tickets,
        me::get_my_ticket,
        me::add_my_message,
        me::claim_tickets,
        public::open_ticket,
        public::get_public_ticket,
        public::add_public_message,
        public::verify_ticket,
        settings::list_teams,
        settings::create_team,
        settings::get_team,
        settings::delete_team,
        settings::set_member,
        settings::remove_member,
        settings::list_rules,
        settings::create_rule,
        settings::delete_rule,
        policy::get_policy,
        policy::set_policy,
        policy::reset_policy,
        policy::report_summary,
        extras::add_link,
        extras::remove_link,
        extras::escalate,
        extras::rate_mine,
        extras::rate_public,
        extras::list_macros,
        extras::create_macro,
        extras::update_macro,
        extras::delete_macro,
        extras::render_macro,
        ai::suggest_reply,
        ai::list_drafts,
        auto::approve_macro,
        auto::preview,
        auto::list_auto_replies,
        auto::feedback_mine,
        auto::feedback_public,
        auto::handoff_mine,
        auto::handoff_public,
    ]
    .with_state(service)
}
