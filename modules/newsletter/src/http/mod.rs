//! Endpoint REST của module `newsletter`, dưới `/api/v1/newsletter`. Handler chỉ lấy dữ liệu
//! vào, gọi service và trả kết quả; mọi logic (kể cả kiểm permission) nằm ở service. Mọi route
//! đăng ký qua `routes!` để có tài liệu OpenAPI (luật kiến trúc 6).

mod campaigns;
mod lists;
mod public;
mod settings;
mod subscribers;
mod suppressions;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Routes;
use autoxide_kernel::pagination::{PageQuery, PageRequest};
use autoxide_kernel::routes;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::service::NewsletterService;

pub(crate) use campaigns::CampaignResponse;
pub(crate) use lists::ListResponse;
pub(crate) use subscribers::SubscriberResponse;

pub(crate) fn routes(service: Arc<NewsletterService>) -> Routes {
    routes![
        lists::list_lists,
        lists::create_list,
        lists::get_list,
        lists::update_list,
        lists::delete_list,
        subscribers::list_subscribers,
        subscribers::import_subscribers,
        subscribers::get_subscriber,
        subscribers::update_subscriber,
        subscribers::delete_subscriber,
        subscribers::get_email_data,
        subscribers::delete_email_data,
        campaigns::list_campaigns,
        campaigns::create_campaign,
        campaigns::get_campaign,
        campaigns::update_campaign,
        campaigns::delete_campaign,
        campaigns::send_campaign,
        campaigns::schedule_campaign,
        campaigns::pause_campaign,
        campaigns::resume_campaign,
        campaigns::cancel_campaign,
        campaigns::test_campaign,
        campaigns::preview_campaign,
        settings::get_settings,
        suppressions::list_suppressions,
        suppressions::create_suppression,
        suppressions::delete_suppression,
        suppressions::report_bounce,
        public::public_lists,
        public::subscribe,
    ]
    .with_state(service.clone())
    .merge(
        // Link trong thư vẫn dùng được khi khách chỉ đọc: xác nhận việc đã bắt đầu trước đó,
        // rút lại đồng ý (huỷ đăng ký) luôn phải làm được.
        routes![
            public::confirm,
            public::unsubscribe,
            public::get_preferences,
            public::update_preferences,
        ]
        .allowed_while_read_only()
        .with_state(service),
    )
}

/// Yêu cầu trang, gộp lỗi của nó với lỗi của bộ lọc để báo một lần.
pub(crate) fn page_request(
    query: PageQuery,
    mut problems: Vec<FieldError>,
) -> Result<PageRequest, Error> {
    let page = PageRequest::try_from(query);
    if let Err(error) = &page {
        problems.extend(error.fields().iter().cloned());
    }
    match page {
        Ok(page) if problems.is_empty() => Ok(page),
        _ => Err(Error::validation(problems)),
    }
}

/// Một giá trị liệt kê (`snake_case`) từ tham số `field`; sai thì thêm lỗi.
pub(crate) fn choice<T: for<'de> Deserialize<'de>>(
    raw: Option<&str>,
    field: &str,
    allowed: &str,
    problems: &mut Vec<FieldError>,
) -> Option<T> {
    let raw = raw.map(str::trim).filter(|raw| !raw.is_empty())?;
    serde_json::from_value(Value::String(raw.to_owned()))
        .map_err(|_| {
            problems.push(
                FieldError::new(field, "invalid", "must be one of {allowed}")
                    .with_param("allowed", allowed),
            );
        })
        .ok()
}

/// Một UUID từ tham số `field`; sai thì thêm lỗi.
pub(crate) fn uuid_param(
    raw: Option<&str>,
    field: &str,
    problems: &mut Vec<FieldError>,
) -> Option<uuid::Uuid> {
    let raw = raw.map(str::trim).filter(|raw| !raw.is_empty())?;
    raw.parse().map_err(|_| problems.push(FieldError::new(field, "invalid", "must be a UUID"))).ok()
}

/// Tham số bắt buộc `field`.
pub(crate) fn required<'a>(value: Option<&'a str>, field: &str) -> Result<&'a str, Error> {
    value
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| Error::validation(vec![FieldError::new(field, "required", "is required")]))
}

// Trường JSON có ba trạng thái: không gửi (`None`), `null` (`Some(None)`), có giá trị.
pub(crate) fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}
