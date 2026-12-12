//! Báo quản trị viên của khách khi có sự cố họ phải xử lý mà không ai khác thấy:
//!
//! - `webhooks.endpoint_paused`: máy chủ tắt một webhook endpoint (gửi hỏng nhiều ngày, người chịu trách nhiệm mất quyền).
//! - `files.file_infected`: máy quét virus thấy mã độc, file bị cách ly.
//! - `mail.address_suppressed`: một địa chỉ mail bị chặn vì dội nhiều lần hay bị báo spam (chặn tay thì không báo:
//!   chính quản trị viên làm).
//!
//! Không lộ dữ liệu nhạy cảm: chỉ ID, mã lý do, gốc địa chỉ webhook (`scheme://host`, event đã bỏ đường dẫn và thông
//! tin đăng nhập), tên mối đe doạ do máy quét đặt — không địa chỉ email, tên hay nội dung file.
//!
//! Chống gửi hàng loạt bằng `dedupe_key` theo sự cố và khoảng thời gian: webhook một tin mỗi endpoint mỗi ngày (UTC);
//! file nhiễm và địa chỉ bị chặn một tin mỗi khách mỗi giờ (một đợt tải lên hàng loạt hay một chiến dịch gửi tới danh
//! sách hỏng chỉ thành một tin; câu chữ nói rõ các sự cố cùng giờ không báo lại). Mốc thời gian lấy từ lúc event xảy ra
//! (`occurred_at`), không phải lúc nhận, nên event giao lại rơi vào đúng khoá cũ và không gửi trùng.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use serde_json::{Value, json};

use crate::api::{Notification, NotificationKind, Reason, Recipient};
use crate::registry;
use crate::service::NotificationsService;

/// Event của module `webhooks`: máy chủ tắt một endpoint (`subject` = `webhooks.endpoint:<id>`).
pub(crate) const WEBHOOK_PAUSED: &str = "webhooks.endpoint_paused";
/// Event của module `files`: file bị cách ly vì nhiễm mã độc.
pub(crate) const FILE_INFECTED: &str = "files.file_infected";
/// Event của module `mail`: một địa chỉ bị chặn.
pub(crate) const MAIL_SUPPRESSED: &str = "mail.address_suppressed";

/// Mọi event sự cố mà module nghe.
pub(crate) const ALL: [&str; 3] = [WEBHOOK_PAUSED, FILE_INFECTED, MAIL_SUPPRESSED];

/// Chữ do hệ thống khác đặt (mã, tên mối đe doạ) viết trên một dòng, chỉ ký tự an toàn, tối đa `max` ký tự: không
/// chen được câu hay link vào thư.
fn token(value: &Value, max: usize) -> String {
    let raw = value.as_str().unwrap_or_default();
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '/'))
        .take(max)
        .collect();
    if clean.is_empty() { "-".to_owned() } else { clean }
}

pub(crate) struct IncidentListener(pub Arc<NotificationsService>);

impl IncidentListener {
    /// Loại tin, tham số và khoá chống trùng (chưa kèm người nhận) cho `event`; `None`: không báo.
    fn plan(event: &Delivered) -> Option<(NotificationKind, Value, String)> {
        let payload = &event.payload;
        let hour = event.occurred_at.format("%Y-%m-%dT%H");
        match event.name.as_str() {
            WEBHOOK_PAUSED => {
                let endpoint = event
                    .subject
                    .as_deref()
                    .and_then(|subject| subject.strip_prefix("webhooks.endpoint:"))
                    .map_or_else(|| event.id.to_string(), str::to_owned);
                let after = &payload["after"];
                let day = event.occurred_at.format("%Y-%m-%d");
                Some((
                    registry::WEBHOOK_PAUSED,
                    json!({
                        "endpoint": token(&json!(endpoint), 64),
                        "origin": token(&after["url"], 200),
                        "reason": token(&after["paused_reason"], 40),
                    }),
                    format!("webhook_paused:{endpoint}:{day}"),
                ))
            }
            FILE_INFECTED => Some((
                registry::FILE_INFECTED,
                json!({
                    "file": token(&payload["file_id"], 64),
                    "threat": token(&payload["threat"], 100),
                }),
                format!("file_infected:{hour}"),
            )),
            MAIL_SUPPRESSED => {
                let reason = payload["reason"].as_str().unwrap_or_default();
                if reason == "manual" {
                    return None;
                }
                Some((
                    registry::MAIL_SUPPRESSED,
                    json!({
                        "reason": token(&payload["reason"], 40),
                        "bounce": token(&payload["bounce_id"], 64),
                    }),
                    format!("mail_suppressed:{hour}"),
                ))
            }
            _ => None,
        }
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for IncidentListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some((kind, params, key)) = Self::plan(event) else {
            return Ok(());
        };
        let notification = Notification::new(kind.key(), Recipient::TenantAdmins, params, key)
            .reason(Reason::Role);
        self.0.notify(&event.tenant, notification).await?;
        Ok(())
    }
}
