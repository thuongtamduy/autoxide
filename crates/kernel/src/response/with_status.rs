//! `{"data": ...}` with a status chosen at run time (experimental tier).

use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::Data;
use crate::error::Error;

/// `{"data": ...}` with a success status the handler picks at run time, when one endpoint answers
/// with different statuses (signing in: 200 with tokens, 201 when the account was just made, 202 when a second
/// factor is still needed). A status outside `200..=299` answers `500`. Use `Data`, `Created`, `Accepted`,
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
