//! Endpoint REST của module `automations`, dưới `/api/v1/automations`. Handler chỉ: lấy dữ liệu vào
//! → kiểm permission → gọi service → trả envelope. Mọi route đăng ký qua `routes!` để có tài liệu
//! OpenAPI (luật kiến trúc 6).

pub(crate) mod catalog;
pub(crate) mod rules;
pub(crate) mod runs;

use std::sync::Arc;

use autoxide_kernel::http::Routes;
use autoxide_kernel::routes;

use crate::service::Automations;

pub(crate) fn routes(service: Arc<Automations>) -> Routes {
    routes![
        rules::list_rules,
        rules::create_rule,
        rules::get_rule,
        rules::update_rule,
        rules::delete_rule,
        rules::enable_rule,
        rules::disable_rule,
        runs::run_rule,
        runs::list_runs,
        runs::get_run,
        runs::retry_run,
        runs::approve_run,
        runs::reject_run,
        catalog::test_rule,
        catalog::get_catalog,
        catalog::list_templates,
    ]
    .with_state(service)
}
