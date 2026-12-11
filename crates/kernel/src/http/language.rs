//! The HTTP language-selection layer: reads `Accept-Language`, translates the error `title` and `detail` (and each
//! cell's), points `type` at the module's error page when it declares one, and writes `Content-Language`.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;

use crate::error::Error;
use crate::i18n::{Language, Translations};
use crate::response::Problem;

// Handler viết `language: Language` để biết ngôn ngữ client muốn (vd để gửi mail đúng
// ngôn ngữ); không bao giờ lỗi — thiếu header thì tiếng Anh.
impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Language {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Language::negotiate(
            parts.headers.get(header::ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok()),
        ))
    }
}

pub(super) async fn localize(
    translations: Arc<Translations>,
    request: Request,
    next: Next,
) -> Response {
    let language = Language::negotiate(
        request.headers().get(header::ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok()),
    );
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(language.tag()));
    // Lỗi nào cũng mang chính `Error` trong extensions (do `IntoResponse` của `Error`,
    // hay do lớp chuẩn hoá lỗi gắn vào): dựng lại thân Problem với `title` và `detail` đã dịch, `type` trỏ trang lỗi
    // của module nếu module khai (`Manifest::error_docs`).
    let Some(error) = response.extensions().get::<Arc<Error>>().cloned() else {
        return response;
    };
    // Tiếng Anh và mã không có trang riêng: thân đã đúng, khỏi dựng lại.
    if language == Language::En && translations.module_docs(error.code()).is_none() {
        return response;
    }
    let status: StatusCode = response.status();
    let mut problem = Problem::from(error.as_ref());
    problem.type_uri = translations.problem_type(error.code());
    problem.status = status.as_u16();
    problem.title = translations.status_title(status.as_u16(), language);
    problem.detail = translations.message(&error, language);
    // Câu của từng ô cũng dịch; `errors` dựng theo đúng thứ tự `error.fields()`.
    for (entry, field) in problem.errors.iter_mut().zip(error.fields()) {
        entry.detail = translations.field_message(field, language);
    }
    let Ok(body) = serde_json::to_vec(&problem) else {
        return response;
    };
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(body))
}
