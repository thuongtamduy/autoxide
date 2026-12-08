//! Kết quả từng kênh của bộ nháp chiến dịch.

use autoxide_kernel::error::Error;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Kết quả của một kênh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChannelResult {
    pub channel: String,
    /// `created` hay `failed`.
    pub status: String,
    /// Loại bản nháp: `content.entry`, `content.banner`, `newsletter.campaign`.
    pub kind: Option<String>,
    pub id: Option<Uuid>,
    /// Kênh `page`: lượt AI đang dựng bố cục (theo dõi ở `GET /entries/{id}/ai/thread`).
    pub turn_id: Option<Uuid>,
    pub error_code: Option<String>,
}

impl ChannelResult {
    pub(super) fn created(channel: &str, kind: &str, id: Uuid) -> Self {
        ChannelResult {
            channel: channel.to_owned(),
            status: "created".to_owned(),
            kind: Some(kind.to_owned()),
            id: Some(id),
            turn_id: None,
            error_code: None,
        }
    }

    pub(super) fn failed(channel: &str, error: &Error) -> Self {
        tracing::warn!(channel, code = error.code(), "campaign draft channel failed");
        ChannelResult {
            channel: channel.to_owned(),
            status: "failed".to_owned(),
            kind: None,
            id: None,
            turn_id: None,
            error_code: Some(error.code().to_owned()),
        }
    }
}
