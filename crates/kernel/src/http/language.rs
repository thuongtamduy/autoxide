//! The HTTP language-selection layer: reads `Accept-Language`, translates the error `title` and `detail` (and each
//! cell's), points `type` at the module's error page when it declares one, and writes `Content-Language`.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, header};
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
        Ok(asked(&parts.headers))
    }
}

/// The language a request with `headers` asks for.
pub(super) fn asked(headers: &HeaderMap) -> Language {
    Language::negotiate(headers.get(header::ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok()))
}

/// The body of `error` in `language`: translated title, message and field messages; `type` points at the module's
/// error page when it declares one (`Manifest::error_docs`).
pub(super) fn problem(translations: &Translations, error: &Error, language: Language) -> Problem {
    let mut problem = Problem::from(error);
    problem.type_uri = translations.problem_type(error.code());
    problem.title = translations.status_title(problem.status, language);
    problem.detail = translations.message(error, language);
    // `errors` dựng theo đúng thứ tự `error.fields()`.
    for (entry, field) in problem.errors.iter_mut().zip(error.fields()) {
        entry.detail = translations.field_message(field, language);
    }
    problem
}

/// Like [`localize`], for the layers OUTSIDE it (idempotency, the limit per address): translates an error one of them
/// built; a response that already has its `Content-Language` passes unchanged.
// Lớp idempotency phải ở ngoài lớp ngôn ngữ (nó lưu đúng response client nhận lần đầu), nên lỗi của chính nó không đi qua
// `localize`; giới hạn theo địa chỉ cũng vậy. Bản phát lại mang `Content-Language` của lần đầu nên không bị đụng.
pub(super) async fn localize_outer(
    translations: Arc<Translations>,
    request: Request,
    next: Next,
) -> Response {
    let language = asked(request.headers());
    let response = next.run(request).await;
    if response.headers().contains_key(header::CONTENT_LANGUAGE)
        || response.extensions().get::<Arc<Error>>().is_none()
    {
        return response;
    }
    translated(&translations, language, response)
}

pub(super) async fn localize(
    translations: Arc<Translations>,
    request: Request,
    next: Next,
) -> Response {
    let language = asked(request.headers());
    let response = next.run(request).await;
    translated(&translations, language, response)
}

/// Writes `Content-Language`, and the body again in `language` when the response is an error.
fn translated(translations: &Translations, language: Language, mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(language.tag()));
    // Lỗi nào cũng mang chính `Error` trong extensions (do `IntoResponse` của `Error`, hay do lớp chuẩn hoá lỗi gắn
    // vào): dựng lại thân Problem đã dịch.
    let Some(error) = response.extensions().get::<Arc<Error>>().cloned() else {
        return response;
    };
    // Tiếng Anh và mã không có trang riêng: thân đã đúng, khỏi dựng lại.
    if language == Language::En && translations.module_docs(error.code()).is_none() {
        return response;
    }
    // Trạng thái của response, không phải của `Error`: một lớp có thể đã đổi nó.
    let status = response.status().as_u16();
    let mut problem = problem(translations, &error, language);
    if problem.status != status {
        problem.status = status;
        problem.title = translations.status_title(status, language);
    }
    let Ok(body) = serde_json::to_vec(&problem) else {
        return response;
    };
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(body))
}
