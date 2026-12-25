//! Báo người duyệt được khi có thứ mới chờ duyệt mà không ai khác thấy:
//!
//! - `auth.role_activation_requested`: ai đó xin bật tạm một role — người giữ `auth.roles.manage` nhờ membership ở đơn vị đó hay
//!   đơn vị trên nó, trừ chính người xin (không tự duyệt được). Người quản lý role ở nhánh khác bấm duyệt thì `auth` coi như
//!   từ chối (`approver_out_of_scope`: họ không cấp được role ở đơn vị này), nên không mời họ. Nhóm bảo mật như yêu cầu hỗ trợ: yêu cầu hết hạn nếu không ai thấy.
//! - `auth.api_key_created` mà key ở trạng thái `pending` — người giữ `auth.api_keys.approve`.
//! - `organizations.unit_created` mà đơn vị ở trạng thái `pending` — người giữ `organizations.units.manage` ở đơn vị đó (kể cả
//!   giữ ở đơn vị cha), đúng những người duyệt được nó.
//!
//! Một người nhận một tin cho cả loạt: khoá chống trùng theo giờ (UTC, lúc event xảy ra) nên nhập một lúc trăm đơn vị ở nhiều
//! nhánh, hay một người tạo hàng loạt key, mỗi người duyệt chỉ nhận một tin về việc đầu tiên trong phạm vi của họ; câu chữ nói
//! rõ các việc cùng giờ không báo lại (số còn chờ xem ở danh sách và số liệu tổng quan). Không nêu tên hay email người xin, không
//! chép lý do họ gõ: người duyệt đọc ở chính yêu cầu.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use serde_json::json;

use crate::api::{Notification, NotificationKind, Reason, Recipient};
use crate::registry;
use crate::responsible::{Responsible, one_line, tell, token, uuid_of};
use crate::service::NotificationsService;

/// Event của module `auth`: xin bật tạm một role, chờ duyệt.
pub(crate) const ROLE_REQUESTED: &str = "auth.role_activation_requested";
/// Event của module `auth`: một API key vừa tạo (`after.status` = `pending` khi chờ duyệt).
pub(crate) const API_KEY_CREATED: &str = "auth.api_key_created";
/// Event của module `organizations`: một đơn vị vừa tạo (`after.status` = `pending` khi chờ duyệt).
pub(crate) const UNIT_CREATED: &str = "organizations.unit_created";

/// Mọi event mà [`ApprovalListener`] nghe.
pub(crate) const ALL: [&str; 3] = [ROLE_REQUESTED, API_KEY_CREATED, UNIT_CREATED];

const ROLES_MANAGE: &str = "auth.roles.manage";
const API_KEYS_APPROVE: &str = "auth.api_keys.approve";
const UNITS_MANAGE: &str = "organizations.units.manage";

pub(crate) struct ApprovalListener(pub Arc<NotificationsService>);

impl ApprovalListener {
    /// Loại tin, tham số, khoá chống trùng và người duyệt được; `None`: không có gì chờ duyệt.
    fn plan(
        event: &Delivered,
    ) -> Option<(NotificationKind, serde_json::Value, String, Responsible)> {
        let after = &event.payload["after"];
        let hour = event.occurred_at.format("%Y-%m-%dT%H");
        match event.name.as_str() {
            ROLE_REQUESTED => {
                let (user, role) = (uuid_of(&after["user_id"])?, uuid_of(&after["role_id"])?);
                let unit = uuid_of(&after["org_id"]);
                let place = unit.map_or_else(|| "-".to_owned(), |id| id.simple().to_string());
                Some((
                    registry::ROLE_ACTIVATION_REQUESTED,
                    json!({
                        "role": one_line(&after["role"], 100),
                        "minutes": after["minutes"].as_i64().unwrap_or_default(),
                        "request": token(&after["approval_id"], 64),
                    }),
                    // Xin, huỷ rồi xin lại cùng role: một tin mỗi giờ, không ai bắn được hàng loạt mail tới người duyệt.
                    // UUID viết gọn: khoá cộng `:<user id>` của người nhận phải trong 160 byte (`Notification::problems`).
                    format!("role:{}:{}:{place}:{hour}", user.simple(), role.simple()),
                    Responsible::in_line(ROLES_MANAGE, unit),
                ))
            }
            API_KEY_CREATED if after["status"] == "pending" => {
                let owner = uuid_of(&after["user_id"])?;
                Some((
                    registry::API_KEY_PENDING,
                    json!({"prefix": token(&after["prefix"], 40)}),
                    format!("api_key_pending:{owner}:{hour}"),
                    Responsible::in_tenant(API_KEYS_APPROVE),
                ))
            }
            UNIT_CREATED if after["status"] == "pending" => {
                let unit = uuid_of(&after["org_id"])?;
                Some((
                    registry::UNIT_PENDING,
                    json!({"unit": one_line(&after["name"], 100)}),
                    format!("unit_pending:{hour}"),
                    Responsible::at(UNITS_MANAGE, Some(unit)),
                ))
            }
            _ => None,
        }
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for ApprovalListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some((kind, params, key, who)) = Self::plan(event) else {
            return Ok(());
        };
        let notification = Notification::new(kind.key(), Recipient::TenantAdmins, params, key)
            .reason(Reason::Role);
        // Người xin không tự duyệt được: không báo họ.
        tell(&self.0, &event.tenant, who, event.actor.user_id, notification).await
    }
}
