//! Endpoint REST của module `conversations`, dưới `/api/v1/conversations`. Handler chỉ: lấy dữ liệu
//! vào → gọi service → trả envelope. Hai nhóm: nhân viên (`/threads`, theo permission ở nút), người
//! mua (`/me/…`, chỉ cuộc của mình). Thời gian thực: stream SSE của kernel
//! (`GET /api/v1/kernel/events/stream?names=conversations.*`).

mod me;
mod staff;
pub(crate) mod views;
pub(crate) mod voice;

use std::sync::Arc;

use autoxide_kernel::http::{Routes, Schema, Validate};
use autoxide_kernel::response::{Created, Saved};
use serde::Deserialize;
use uuid::Uuid;

use crate::messages::NewMessage;
use crate::service::{ConversationsService, Message};
use views::MessageResponse;

pub(crate) fn routes(service: Arc<ConversationsService>) -> Routes {
    autoxide_kernel::routes![
        staff::list_threads,
        staff::get_thread,
        staff::list_messages,
        staff::reply,
        staff::read,
        staff::typing,
        staff::recall,
        staff::assign,
        staff::close,
        staff::escalate,
        staff::suggest_reply,
        staff::block,
        staff::unblock,
        staff::report,
        staff::list_reports,
        staff::resolve_report,
        me::list_mine,
        me::start,
        me::get_mine,
        me::list_my_messages,
        me::add_my_message,
        me::read_mine,
        me::typing_mine,
        me::recall_mine,
        me::close_mine,
        me::handoff,
        me::report_mine,
        voice::voice_info,
        voice::start_call,
        voice::request_callback,
        voice::cancel_callback,
        voice::list_callbacks,
        voice::call_back,
        voice::close_callback,
        voice::list_calls,
        voice::agent_session,
        voice::get_recording,
        voice::delete_recording,
        voice::get_line,
        voice::set_line,
        voice::receive_webhook,
    ]
    .with_state(service)
}

/// A chat message to send.
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = ConversationMessageRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageRequest {
    /// Plain text; may be empty when you send images.
    #[serde(default)]
    body: String,
    /// An id your app makes up for this message (1 to 100 characters): sending again with the same
    /// id does not add a second message.
    client_id: String,
    /// Images from the media library (customers: only images they uploaded); at most 5.
    #[serde(default)]
    media_ids: Vec<Uuid>,
}

impl From<MessageRequest> for NewMessage {
    fn from(input: MessageRequest) -> Self {
        NewMessage { body: input.body, client_id: input.client_id, media_ids: input.media_ids }
    }
}

/// How far you have read.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[schema(as = ReadConversationRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadRequest {
    /// The last message you have read; omitted: the newest message.
    message_id: Option<Uuid>,
}

/// A report of abuse.
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = ReportConversationRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReportRequest {
    /// The message you report; omitted: the whole conversation.
    message_id: Option<Uuid>,
    /// What is wrong, 1 to 1000 characters.
    reason: String,
}

/// 201 cho tin mới, 200 cho tin đã gửi trước với cùng `client_id`.
fn sent(location: String, message: Message, created: bool) -> Saved<MessageResponse> {
    let data = MessageResponse::from(message);
    if created { Saved::Created(Created::new(location, data)) } else { Saved::Existing(data) }
}
