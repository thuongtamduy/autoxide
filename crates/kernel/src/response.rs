//! The shape of every response: the envelope for results, and the standard error body.
//!
//! - Success, one object: `{"data": {...}}` - the [`Data`] type.
//! - Success, a list: `{"data": [...], "pagination": {...}}` - the
//!   [`Page`](crate::pagination::Page) type.
//! - Error: an **RFC 9457 Problem Details** body (`application/problem+json`) - the
//!   [`Problem`] type, with two extension fields `code` and `errors`.
//!
//! Every endpoint uses exactly these three shapes: a client (a person or an AI agent) that learns one
//! endpoint can read every endpoint.

use crate::time::Timestamp;
use std::sync::Arc;

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::{Error, ErrorKind};

// Chú ý: doc comment `///` trên kiểu có `ToSchema` (và trên từng trường của nó)
// được chép nguyên vào tài liệu OpenAPI — nên viết tiếng Anh, cho người gọi API
// đọc. Giải thích cho người đọc code thì viết bằng `//` như đoạn này.
//
// `Data { data: 42 }` thành JSON `{"data": 42}`.
/// Envelope of a single result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Data<T> {
    pub data: T,
}

// Handler trả thẳng `Data { data }` (hoặc `(StatusCode::CREATED, Data { data })`):
// axum gọi `into_response` để đổi thành response JSON.
impl<T: Serialize> IntoResponse for Data<T> {
    fn into_response(self) -> Response {
        Json(self).into_response()
    }
}

/// The result of a command the server took on but finishes later (a redelivery, an export): `202 Accepted`,
/// body `{"data": ...}` describing the work as it stands now. `Ok(Accepted(DeliveryResponse::from(delivery)))`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted<T>(pub T);

impl<T: Serialize> IntoResponse for Accepted<T> {
    fn into_response(self) -> Response {
        (axum::http::StatusCode::ACCEPTED, Json(Data { data: self.0 })).into_response()
    }
}

/// `{"data": ...}` with a success status the handler picks at run time, when one endpoint answers
/// with different statuses (signing in: 200 with tokens, 201 when the account was just made, 202 when a second
/// factor is still needed). A status outside `200..=299` answers `500`. Use [`Data`], [`Created`], [`Accepted`],
/// `Queued` or `NoContent` when the status is fixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithStatus {
    status: u16,
    body: Option<Vec<u8>>,
}

impl WithStatus {
    /// Status `status`, body `{"data": data}`.
    pub fn data(status: u16, data: &impl Serialize) -> Self {
        // Tuần tự hoá ngay (kiểu của `data` có thể khác nhau giữa các nhánh của handler); hỏng thì 500.
        match serde_json::to_vec(&Data { data }) {
            Ok(body) => WithStatus { status, body: Some(body) },
            Err(_) => WithStatus { status: 500, body: None },
        }
    }

    /// The status.
    pub fn status(&self) -> u16 {
        self.status
    }
}

impl IntoResponse for WithStatus {
    fn into_response(self) -> Response {
        let status = match axum::http::StatusCode::from_u16(self.status) {
            Ok(status) if status.is_success() => status,
            _ => {
                return Error::internal("WithStatus with a status that is not 2xx").into_response();
            }
        };
        match self.body {
            Some(body) => (
                status,
                [(
                    axum::http::header::CONTENT_TYPE,
                    axum::http::HeaderValue::from_static("application/json"),
                )],
                body,
            )
                .into_response(),
            None => status.into_response(),
        }
    }
}

/// Like [`Accepted`], with a `Location` header pointing to where the client follows the work (a request it can
/// poll): `202 Accepted`, body `{"data": ...}`. `path` is relative to the API root, as for [`Created`]:
/// `Ok(AcceptedAt::new(format!("/content/translation-requests/{id}"), request))`. Declare the header in the
/// endpoint's `202` response (`headers(("Location" = String, description = "…"))`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AcceptedAt<T> {
    pub path: String,
    pub data: T,
}

impl<T> AcceptedAt<T> {
    pub fn new(path: impl Into<String>, data: T) -> Self {
        AcceptedAt { path: path.into(), data }
    }
}

impl<T: Serialize> IntoResponse for AcceptedAt<T> {
    fn into_response(self) -> Response {
        let location = format!("{}{}", crate::http::API_PREFIX, self.path);
        let mut response = Accepted(self.data).into_response();
        // Đường dẫn do code ghép từ id: không bao giờ sai; phòng hờ thì vẫn trả 202, không `Location`.
        if let Ok(value) = axum::http::HeaderValue::from_str(&location) {
            response.headers_mut().insert(axum::http::header::LOCATION, value);
        }
        response
    }
}

/// The result of a command that creates a record or finds it already done (completing an upload twice):
/// [`Created`] answers 201 with `Location`, `Existing` answers 200 with `{"data": ...}`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Saved<T> {
    /// Created now: `201 Created`.
    Created(Created<T>),
    /// Already there: `200 OK`.
    Existing(T),
}

impl<T: Serialize> IntoResponse for Saved<T> {
    fn into_response(self) -> Response {
        match self {
            Saved::Created(created) => created.into_response(),
            Saved::Existing(data) => Data { data }.into_response(),
        }
    }
}

/// The result of a create command: 201, a `Location` header pointing to the just-created record, body
/// `{"data": ...}`. `path` is relative to the API root, e.g. `/auth/users/<id>` becomes
/// `Location: /api/v1/auth/users/<id>`. The OpenAPI document declares this header for every
/// 201 response (`http::build`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Created<T> {
    pub path: String,
    pub data: T,
    /// Version of the just-created record: when present the response carries `ETag` like `GET` (the client
    /// can continue editing with `If-Match` without re-reading).
    pub version: Option<Timestamp>,
}

impl<T> Created<T> {
    pub fn new(path: impl Into<String>, data: T) -> Self {
        Created { path: path.into(), data, version: None }
    }

    /// Also attaches the `ETag` of version `version` (the record's `updated_at` column).
    #[must_use]
    pub fn tagged(mut self, version: Timestamp) -> Self {
        self.version = Some(version);
        self
    }
}

impl<T: Serialize> IntoResponse for Created<T> {
    fn into_response(self) -> Response {
        let location = format!("{}{}", crate::http::API_PREFIX, self.path);
        let mut response = match axum::http::HeaderValue::from_str(&location) {
            Ok(location) => (
                axum::http::StatusCode::CREATED,
                [(axum::http::header::LOCATION, location)],
                Json(Data { data: self.data }),
            )
                .into_response(),
            // Đường dẫn do code ghép từ id: không bao giờ sai; phòng hờ thì vẫn trả 201.
            Err(_) => {
                (axum::http::StatusCode::CREATED, Json(Data { data: self.data })).into_response()
            }
        };
        if let Some(version) = self.version
            && let Ok(value) = axum::http::HeaderValue::from_str(&crate::version::etag(version))
        {
            response.headers_mut().insert(axum::http::header::ETAG, value);
        }
        response
    }
}

/// An error, as RFC 9457 Problem Details. Branch on `code`; show `detail` to people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct Problem {
    /// Stable URI of the problem type, built from `code`: a link to the row of this code in the
    /// error catalog (HTTP status, message, what to do). Same code, same URI, on every server.
    #[serde(rename = "type")]
    #[schema(
        example = "https://github.com/thuongtamduy/autoxide/blob/main/docs/error-codes.md#validation_failed"
    )]
    pub type_uri: String,
    /// The standard phrase for the HTTP status, e.g. `Not Found`.
    #[schema(example = "Unprocessable Entity")]
    pub title: String,
    /// The HTTP status code, repeated in the body.
    #[schema(example = 422)]
    pub status: u16,
    /// Stable machine-readable identifier of the problem. Branch on this, never
    /// on `detail`.
    #[schema(example = "validation_failed")]
    pub code: String,
    /// Human-readable explanation of what went wrong and how to fix it.
    pub detail: String,
    /// One entry per invalid input field. Present only for validation problems.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ProblemField>,
    /// Finer, stable reason for some codes, documented with the code — e.g. for a refused link
    /// token: `expired`, `used` or `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "expired")]
    pub reason: Option<String>,
    /// For `precondition_failed` on endpoints that say so: the record as it is now on the server,
    /// in the same shape as reading it. Its version is in the `ETag` header: merge your change
    /// into it and send that `ETag` in `If-Match`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<serde_json::Value>,
}

/// One invalid field of the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct ProblemField {
    /// Path to the field: `name`, `address.city`, `items[2].quantity`.
    #[schema(example = "name")]
    pub field: String,
    /// Stable identifier of the kind of problem: `required`, `length`, `range`…
    #[schema(example = "length")]
    pub code: String,
    /// What the value must look like.
    #[schema(example = "must be between 1 and 50 characters long")]
    pub detail: String,
}

/// Content type of an RFC 9457 error body.
pub(crate) const PROBLEM_CONTENT_TYPE: &str = "application/problem+json";

/// The error catalog that `Problem.type` points into (generated by `cargo xtask regen`).
const ERROR_CATALOG: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/docs/error-codes.md");

/// The `type` URI of a problem with this `code`: the catalog row of the code
/// (`…/docs/error-codes.md#<code>`). Codes are `snake_case` with dots, valid in a URI fragment as is.
//
// Một URI cố định cho mỗi mã, không phụ thuộc máy chủ (RFC 9457 §3.1.1 khuyên URI tuyệt đối): agent
// nhận ra cùng một lỗi trên mọi bản cài, và người đọc mở được trang giải thích. Mã của module ngoài
// repo không có dòng trong danh mục; đầu trang nói xem tài liệu của module đó.
pub fn problem_type(code: &str) -> String {
    format!("{ERROR_CATALOG}#{code}")
}

impl From<&Error> for Problem {
    fn from(error: &Error) -> Self {
        let status = status_of(error);
        Problem {
            type_uri: problem_type(error.code()),
            title: status.canonical_reason().unwrap_or("Error").to_owned(),
            status: status.as_u16(),
            code: error.code().to_owned(),
            detail: error.message(),
            errors: error
                .fields()
                .iter()
                .map(|field| ProblemField {
                    field: field.field.clone(),
                    code: field.code.clone(),
                    detail: field.message.clone(),
                })
                .collect(),
            reason: error.reason().map(str::to_owned),
            current: error.current().map(|(record, _)| record.clone()),
        }
    }
}

fn status_of(error: &Error) -> StatusCode {
    // Mã trong `ErrorKind::status` đều hợp lệ; nhánh dự phòng chỉ để không phải
    // `unwrap`.
    StatusCode::from_u16(error.kind().status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

// Handler trả `Result<_, Error>`; axum gọi hàm này để đổi lỗi thành response.
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let problem = Problem::from(&self);
        let mut response = (status_of(&self), Json(problem)).into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_CONTENT_TYPE));
        // RFC 9110 bắt 401 phải nói cách xác thực; RFC 6750: cách đó là bearer token. Lỗi khác mang challenge
        // riêng (403 `insufficient_scope` của token OAuth, RFC 6750 §3.1) cũng gửi nó.
        let challenge = self.challenge().and_then(|value| HeaderValue::from_str(value).ok());
        match (self.kind() == ErrorKind::Unauthenticated, challenge) {
            (_, Some(challenge)) => {
                response.headers_mut().insert(header::WWW_AUTHENTICATE, challenge);
            }
            (true, None) => {
                response
                    .headers_mut()
                    .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            (false, None) => {}
        }
        if let Some((_, version)) = self.current()
            && let Ok(value) = HeaderValue::from_str(&crate::version::etag(*version))
        {
            response.headers_mut().insert(header::ETAG, value);
        }
        if let Some(seconds) = self.retry_after() {
            response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        // Lỗi 429 của một tầng giới hạn: nói rõ chính sách nào từ chối, hết hạn mức, chờ bao lâu (bản nháp
        // IETF RateLimit header, `Retry-After` không sớm hơn cuối cửa sổ).
        if let Some(policy) = self.rate_limit() {
            let wait = self.retry_after().unwrap_or(policy.window);
            crate::http::rate_limit_headers::append(response.headers_mut(), policy, 0, wait);
        }
        // Gửi kèm chính lỗi (có nguyên nhân gốc) trong "extensions" của response:
        // phần này không ra tới client, nhưng middleware ghi log đọc được.
        response.extensions_mut().insert(Arc::new(self));
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::FieldError;

    #[test]
    fn accepted_at_tra_202_kem_location_va_than_data() {
        let response =
            AcceptedAt::new("/content/translation-requests/7", serde_json::json!({"id": 7}))
                .into_response();
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
        assert_eq!(
            response.headers()[axum::http::header::LOCATION],
            "/api/v1/content/translation-requests/7"
        );
        // Đường dẫn không làm được header: vẫn 202, không `Location`.
        let response = AcceptedAt::new("/x\n", 1).into_response();
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
        assert!(!response.headers().contains_key(axum::http::header::LOCATION));
    }

    async fn body_json(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn with_status_chon_ma_luc_chay() {
        let response =
            WithStatus::data(202, &serde_json::json!({"mfa_token": "t"})).into_response();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(body_json(response).await, serde_json::json!({"data": {"mfa_token": "t"}}));
        let created = WithStatus::data(201, &1).into_response();
        assert_eq!(created.status(), StatusCode::CREATED);
        assert!(created.headers().get(header::LOCATION).is_none());
        // Không phải 2xx: lỗi nội bộ, không gửi mã sai.
        assert_eq!(
            WithStatus::data(404, &1).into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn data_la_envelope_cua_ket_qua_don() {
        let response = Data { data: serde_json::json!({"id": 1}) }.into_response();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(body_json(response).await, serde_json::json!({"data": {"id": 1}}));
    }

    #[tokio::test]
    async fn tao_moi_tra_201_location_va_envelope() {
        let response = Created::new("/notes/42", serde_json::json!({"id": 42})).into_response();

        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(response.headers()[header::LOCATION], "/api/v1/notes/42");
        assert_eq!(body_json(response).await, serde_json::json!({"data": {"id": 42}}));
    }

    #[tokio::test]
    async fn luu_tra_201_khi_tao_200_khi_da_co() {
        let created = Saved::Created(Created::new("/files/1", serde_json::json!({"id": 1})));
        let response = created.into_response();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(response.headers()[header::LOCATION], "/api/v1/files/1");
        let response = Saved::Existing(serde_json::json!({"id": 1})).into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, serde_json::json!({"data": {"id": 1}}));
    }

    #[tokio::test]
    async fn nhan_viec_tra_202_va_envelope() {
        let response = Accepted(serde_json::json!({"id": 7})).into_response();

        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(body_json(response).await, serde_json::json!({"data": {"id": 7}}));
    }

    #[tokio::test]
    async fn loi_co_thoi_gian_cho_thi_kem_retry_after() {
        let error = Error::too_many_requests("rate_limited", "Slow down.").with_retry_after(7);

        let response = error.into_response();

        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "7");
        let plain = Error::too_many_requests("rate_limited", "Slow down.").into_response();
        assert!(!plain.headers().contains_key(header::RETRY_AFTER));
    }

    #[tokio::test]
    async fn loi_401_noi_cach_xac_thuc() {
        let unauthenticated = Error::unauthenticated("auth.missing_token", "Sign in.");
        let forbidden = Error::forbidden("auth.forbidden", "No.");

        let unauthenticated = unauthenticated.into_response();
        let forbidden = forbidden.into_response();

        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(unauthenticated.headers()[header::WWW_AUTHENTICATE], "Bearer");
        assert!(!forbidden.headers().contains_key(header::WWW_AUTHENTICATE));
    }

    #[tokio::test]
    async fn loi_thanh_problem_details() {
        let error = Error::not_found("notes.note_not_found", "Note {id} does not exist.")
            .with_param("id", 7);

        let response = error.into_response();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()[header::CONTENT_TYPE], PROBLEM_CONTENT_TYPE);
        assert_eq!(
            body_json(response).await,
            serde_json::json!({
                "type": "https://github.com/thuongtamduy/autoxide/blob/main/docs/error-codes.md#notes.note_not_found",
                "title": "Not Found",
                "status": 404,
                "code": "notes.note_not_found",
                "detail": "Note 7 does not exist.",
            })
        );
    }

    #[tokio::test]
    async fn loi_dau_vao_co_danh_sach_truong() {
        let error = Error::validation(vec![FieldError::new("name", "length", "must not be empty")]);

        let body = body_json(error.into_response()).await;

        assert_eq!(body["status"], 422);
        assert_eq!(body["title"], "Unprocessable Entity");
        assert_eq!(body["code"], "validation_failed");
        assert_eq!(
            body["errors"],
            serde_json::json!([{"field": "name", "code": "length", "detail": "must not be empty"}])
        );
    }

    #[tokio::test]
    async fn loi_noi_bo_khong_lo_nguyen_nhan_nhung_giu_cho_log() {
        let response =
            Error::internal("password authentication failed for user app").into_response();

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        // Middleware ghi log lấy lại được lỗi đầy đủ…
        let logged = response.extensions().get::<Arc<Error>>().unwrap().to_string();
        assert!(logged.contains("password authentication failed"), "{logged}");
        // …còn client thì không thấy.
        let body = body_json(response).await.to_string();
        assert!(body.contains("\"code\":\"internal_error\""), "{body}");
        assert!(!body.contains("password"), "{body}");
    }

    #[test]
    fn problem_doc_lai_duoc_tu_json() {
        let problem = Problem::from(&Error::conflict("c", "m"));
        let json = serde_json::to_string(&problem).unwrap();
        // `errors` rỗng thì không có mặt trong JSON, và đọc lại vẫn được.
        assert!(!json.contains("errors"), "{json}");
        assert_eq!(serde_json::from_str::<Problem>(&json).unwrap(), problem);
    }

    #[derive(Serialize, ToSchema)]
    struct Sample {
        id: u32,
    }

    #[derive(Serialize, ToSchema)]
    struct Other {
        name: String,
    }

    // Chỉ để macro sinh tài liệu; không ai gọi hai hàm này.
    #[utoipa::path(get, path = "/samples/1", responses((status = 200, body = Data<Sample>)))]
    #[allow(dead_code)]
    async fn sample() {}

    #[utoipa::path(
        get,
        path = "/others/1",
        responses((status = 200, body = Data<Other>), (status = 404, body = Problem))
    )]
    #[allow(dead_code)]
    async fn other() {}

    #[derive(utoipa::OpenApi)]
    #[openapi(paths(sample, other))]
    struct Document;

    #[test]
    fn openapi_tach_envelope_theo_kieu_ben_trong() {
        use utoipa::OpenApi;
        // Hai endpoint trả `Data` với hai kiểu dữ liệu khác nhau phải thành hai
        // schema riêng; nếu chung một tên thì tài liệu của endpoint này đè lên
        // endpoint kia.
        let document = serde_json::to_value(Document::openapi()).unwrap();
        let schemas = document["components"]["schemas"].as_object().unwrap();
        let names: Vec<&str> = schemas.keys().map(String::as_str).collect();

        assert_eq!(
            names,
            ["Data_Other", "Data_Sample", "Other", "Problem", "ProblemField", "Sample"]
        );
        assert_eq!(schemas["Data_Sample"]["required"], serde_json::json!(["data"]));
        assert!(schemas["Data_Sample"]["properties"]["data"]["properties"]["id"].is_object());
        // Doc comment `///` của kiểu đi thẳng vào tài liệu API: phải là tiếng Anh.
        assert_eq!(schemas["Data_Sample"]["description"], "Envelope of a single result.");
        let ok = &document["paths"]["/others/1"]["get"]["responses"]["200"];
        assert_eq!(
            ok["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/Data_Other"
        );
    }
}
