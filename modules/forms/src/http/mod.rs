//! Endpoint REST của module `forms`, dưới `/api/v1/forms`. Handler chỉ lấy dữ liệu vào, gọi
//! service và trả kết quả; mọi logic (kể cả kiểm permission) nằm ở service. Mọi route đăng ký
//! qua `routes!` để có tài liệu OpenAPI (luật kiến trúc 6).

mod admin;
mod exports;
mod inbox;
mod public;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Routes;
use autoxide_kernel::pagination::{PageQuery, PageRequest};
use autoxide_kernel::routes;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::service::FormsService;

pub(crate) use admin::{FormResponse, counted as counted_forms};
pub(crate) use inbox::SubmissionResponse;
pub(crate) use public::PublicFormResponse;

pub(crate) fn routes(service: Arc<FormsService>) -> Routes {
    // Khách chỉ đọc vẫn xuất được dữ liệu của mình (đối chiếu thiết kế 2, A-3.11).
    routes![exports::create_export]
        .allowed_while_read_only()
        .merge(routes![
            admin::list_forms,
            admin::create_form,
            admin::get_form,
            admin::update_form,
            admin::delete_form,
            admin::duplicate_form,
            inbox::list_submissions,
            inbox::export_submissions,
            exports::get_export,
            exports::download_export,
            inbox::get_submission,
            inbox::update_submission,
            inbox::delete_submission,
            inbox::get_email_data,
            inbox::delete_email_data,
            public::get_public_form,
            public::submit_form,
        ])
        .with_state(service)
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

// Trường JSON có ba trạng thái: không gửi (`None`), `null` (`Some(None)`), có giá trị.
pub(crate) fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}
