//! REST của module `inventory`, dưới `/api/v1/inventory`. Mọi route đăng ký qua `routes!` để có
//! tài liệu OpenAPI (luật kiến trúc 6). Handler chỉ: lấy dữ liệu vào → kiểm permission → gọi
//! service → trả envelope.

use std::sync::Arc;

use autoxide_kernel::http::Routes;

use crate::service::InventoryService;

pub(crate) mod alerts;
pub(crate) mod documents;
pub(crate) mod dto;
pub(crate) mod levels;
pub(crate) mod public;
pub(crate) mod purchasing;
pub(crate) mod reservations;

pub(crate) fn routes(service: Arc<InventoryService>) -> Routes {
    levels::routes()
        .merge(reservations::routes())
        .merge(documents::routes())
        .merge(purchasing::routes())
        .merge(public::routes())
        .merge(alerts::routes())
        .with_state(service)
}
