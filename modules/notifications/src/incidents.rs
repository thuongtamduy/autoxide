//! Báo người phụ trách khi có sự cố họ phải xử lý mà không ai khác thấy:
//!
//! - `webhooks.endpoint_failing`, `webhooks.endpoint_paused`: một webhook endpoint bắt đầu hỏng, rồi bị máy chủ tắt (gửi hỏng
//!   nhiều ngày, người chịu trách nhiệm mất quyền) — người giữ `webhooks.manage` ở đơn vị của endpoint (kể cả giữ ở đơn vị cha).
//! - `files.file_infected`: máy quét virus thấy mã độc, file bị cách ly — mọi quản trị viên của khách.
//! - `files.scan_failed`: máy quét không kiểm được một file — người giữ `files.manage`.
//! - `mail.address_suppressed`: một địa chỉ mail bị chặn vì dội nhiều lần hay bị báo spam (chặn tay thì không báo:
//!   chính quản trị viên làm) — mọi quản trị viên.
//! - `mail.smtp_failing`: máy chủ SMTP riêng của khách hỏng liên tục — người giữ `kernel.settings.manage` ở gốc, KHÔNG qua email
//!   (thư đi đúng máy chủ đang hỏng): hộp thư trong ứng dụng và thông báo đẩy.
//! - `kernel.domain_failed`: một tên miền của khách thôi dùng được — người giữ `kernel.domains.manage`.
//! - `audit.chain_broken`: nhật ký kiểm toán không còn khớp chữ ký — người giữ `audit.verify` ở gốc (`audit` đòi ở gốc).
//! - `privacy.breach_recorded`: vừa ghi một sự cố dữ liệu cá nhân — người giữ `privacy.breaches.manage` ở gốc, trừ người vừa ghi.
//! - `auth.api_key_expiring`: key của một tài khoản dịch vụ sắp hết hạn — người giữ `auth.service_accounts.manage` nhờ membership
//!   ở đơn vị của key hay trên nó (tạo key thay đòi bao trùm quyền của tài khoản, người của nhánh khác không làm được).
//! - `auth.scim_token_expiring`: token SCIM sắp hết hạn — người giữ `auth.scim.manage`.
//!
//! Không tới được người phụ trách nào thì mọi quản trị viên của khách nhận ([`crate::responsible`]).
//!
//! Không lộ dữ liệu nhạy cảm: chỉ ID, mã lý do, gốc địa chỉ webhook (`scheme://host`, event đã bỏ đường dẫn và thông
//! tin đăng nhập), tên miền của khách, tên mối đe doạ do máy quét đặt — không địa chỉ email, tên hay nội dung file.
//!
//! Chống gửi hàng loạt bằng `dedupe_key` theo sự cố và khoảng thời gian: webhook một tin mỗi endpoint mỗi loại mỗi ngày
//! (UTC); file nhiễm, file không quét được và địa chỉ bị chặn một tin mỗi người mỗi giờ (một đợt tải lên hàng loạt hay một
//! chiến dịch gửi tới danh sách hỏng chỉ thành một tin; câu chữ nói rõ các sự cố cùng giờ không báo lại); SMTP hỏng và nhật ký
//! kiểm toán hỏng một tin mỗi ngày; key và token sắp hết hạn một tin mỗi cái (`auth` ghi event đúng một lần). Mốc thời gian lấy từ lúc event xảy ra
//! (`occurred_at`), không phải lúc nhận, nên event giao lại rơi vào đúng khoá cũ và không gửi trùng.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Notification, NotificationKind, Reason, Recipient};
use crate::registry;
use crate::responsible::{Responsible, one_line, readable, subject_id, tell, token, uuid_of};
use crate::service::NotificationsService;

/// Event của module `webhooks`: các lần gửi tới một endpoint bắt đầu hỏng.
pub(crate) const WEBHOOK_FAILING: &str = "webhooks.endpoint_failing";
/// Event của module `webhooks`: máy chủ tắt một endpoint (`subject` = `webhooks.endpoint:<id>`).
pub(crate) const WEBHOOK_PAUSED: &str = "webhooks.endpoint_paused";
/// Event của module `files`: file bị cách ly vì nhiễm mã độc.
pub(crate) const FILE_INFECTED: &str = "files.file_infected";
/// Event của module `files`: máy quét không kiểm được một file.
pub(crate) const FILE_SCAN_FAILED: &str = "files.scan_failed";
/// Event của module `mail`: một địa chỉ bị chặn.
pub(crate) const MAIL_SUPPRESSED: &str = "mail.address_suppressed";
/// Event của module `mail`: máy chủ SMTP riêng của khách hỏng liên tục.
pub(crate) const SMTP_FAILING: &str = "mail.smtp_failing";
/// Event của kernel: một tên miền của khách thành `failed`.
pub(crate) const DOMAIN_FAILED: &str = "kernel.domain_failed";
/// Event của module `audit`: chuỗi nhật ký của khách không kiểm được.
pub(crate) const AUDIT_CHAIN_BROKEN: &str = "audit.chain_broken";
/// Event của module `privacy`: vừa ghi một sự cố dữ liệu cá nhân.
pub(crate) const BREACH_RECORDED: &str = "privacy.breach_recorded";
/// Event của module `auth`: key của một tài khoản dịch vụ sắp hết hạn.
pub(crate) const API_KEY_EXPIRING: &str = "auth.api_key_expiring";
/// Event của module `auth`: một token SCIM sắp hết hạn.
pub(crate) const SCIM_TOKEN_EXPIRING: &str = "auth.scim_token_expiring";

/// Mọi event sự cố mà module nghe.
pub(crate) const ALL: [&str; 11] = [
    WEBHOOK_FAILING,
    WEBHOOK_PAUSED,
    FILE_INFECTED,
    FILE_SCAN_FAILED,
    MAIL_SUPPRESSED,
    SMTP_FAILING,
    DOMAIN_FAILED,
    AUDIT_CHAIN_BROKEN,
    BREACH_RECORDED,
    API_KEY_EXPIRING,
    SCIM_TOKEN_EXPIRING,
];

const WEBHOOKS_MANAGE: &str = "webhooks.manage";
const FILES_MANAGE: &str = "files.manage";
const SETTINGS_MANAGE: &str = "kernel.settings.manage";
const DOMAINS_MANAGE: &str = "kernel.domains.manage";
const AUDIT_VERIFY: &str = "audit.verify";
const BREACHES_MANAGE: &str = "privacy.breaches.manage";
const SERVICE_ACCOUNTS_MANAGE: &str = "auth.service_accounts.manage";
const SCIM_MANAGE: &str = "auth.scim.manage";

/// Một tin sự cố sắp gửi.
struct Plan {
    kind: NotificationKind,
    params: Value,
    /// Khoá chống trùng, chưa kèm người nhận.
    key: String,
    /// `None`: mọi quản trị viên của khách.
    who: Option<Responsible>,
    /// Người vừa tự làm việc đó: không báo họ.
    except: Option<Uuid>,
}

pub(crate) struct IncidentListener(pub Arc<NotificationsService>);

impl IncidentListener {
    /// Tin cho `event`; `None`: không báo.
    fn plan(event: &Delivered) -> Option<Plan> {
        let payload = &event.payload;
        let after = &payload["after"];
        let hour = event.occurred_at.format("%Y-%m-%dT%H");
        let day = event.occurred_at.format("%Y-%m-%d");
        let plan = |kind, params, key, who| Plan { kind, params, key, who, except: None };
        let endpoint = || {
            subject_id(event, "webhooks.endpoint:")
                .map_or_else(|| event.id.to_string(), str::to_owned)
        };
        let webhooks = Responsible::at(WEBHOOKS_MANAGE, uuid_of(&after["org_id"]));
        Some(match event.name.as_str() {
            WEBHOOK_FAILING => {
                let endpoint = endpoint();
                plan(
                    registry::WEBHOOK_FAILING,
                    json!({
                        "endpoint": token(&json!(endpoint), 64),
                        "origin": token(&after["url"], 200),
                    }),
                    format!("webhook_failing:{endpoint}:{day}"),
                    Some(webhooks),
                )
            }
            WEBHOOK_PAUSED => {
                let endpoint = endpoint();
                plan(
                    registry::WEBHOOK_PAUSED,
                    json!({
                        "endpoint": token(&json!(endpoint), 64),
                        "origin": token(&after["url"], 200),
                        "reason": token(&after["paused_reason"], 40),
                    }),
                    format!("webhook_paused:{endpoint}:{day}"),
                    Some(webhooks),
                )
            }
            FILE_INFECTED => plan(
                registry::FILE_INFECTED,
                json!({
                    "file": token(&payload["file_id"], 64),
                    "threat": token(&payload["threat"], 100),
                }),
                format!("file_infected:{hour}"),
                None,
            ),
            FILE_SCAN_FAILED => plan(
                registry::FILE_SCAN_FAILED,
                json!({"file": token(&payload["file_id"], 64)}),
                format!("file_scan_failed:{hour}"),
                Some(Responsible::in_tenant(FILES_MANAGE)),
            ),
            MAIL_SUPPRESSED if payload["reason"] != "manual" => plan(
                registry::MAIL_SUPPRESSED,
                json!({
                    "reason": token(&payload["reason"], 40),
                    "bounce": token(&payload["bounce_id"], 64),
                }),
                format!("mail_suppressed:{hour}"),
                None,
            ),
            SMTP_FAILING => plan(
                registry::MAIL_SERVER_FAILING,
                json!({"error": one_line(&payload["error"], 200)}),
                format!("mail_server_failing:{}:{day}", token(&payload["reason"], 40)),
                Some(Responsible::at_root(SETTINGS_MANAGE)),
            ),
            DOMAIN_FAILED => plan(
                registry::DOMAIN_FAILED,
                json!({"domain": token(&payload["domain"], 253)}),
                format!("domain_failed:{}", event.id),
                Some(Responsible::in_tenant(DOMAINS_MANAGE)),
            ),
            AUDIT_CHAIN_BROKEN => plan(
                registry::AUDIT_CHAIN_BROKEN,
                json!({}),
                format!("audit_chain_broken:{day}"),
                Some(Responsible::at_root(AUDIT_VERIFY)),
            ),
            BREACH_RECORDED => Plan {
                except: event.actor.user_id,
                ..plan(
                    registry::PRIVACY_BREACH_RECORDED,
                    json!({
                        "breach": token(&after["id"], 64),
                        "due_at": readable(&after["authority_due_at"]),
                    }),
                    format!("breach_recorded:{}", event.id),
                    Some(Responsible::at_root(BREACHES_MANAGE)),
                )
            },
            API_KEY_EXPIRING | SCIM_TOKEN_EXPIRING => {
                let params = json!({
                    "name": one_line(&after["name"], 100),
                    "prefix": token(&after["prefix"], 40),
                    "expires_at": readable(&after["expires_at"]),
                });
                if event.name == API_KEY_EXPIRING {
                    plan(
                        registry::API_KEY_EXPIRING,
                        params,
                        format!("api_key_expiring:{}", event.id),
                        Some(Responsible::in_line(
                            SERVICE_ACCOUNTS_MANAGE,
                            uuid_of(&after["org_id"]),
                        )),
                    )
                } else {
                    plan(
                        registry::SCIM_TOKEN_EXPIRING,
                        params,
                        format!("scim_token_expiring:{}", event.id),
                        Some(Responsible::in_tenant(SCIM_MANAGE)),
                    )
                }
            }
            _ => return None,
        })
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for IncidentListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(Plan { kind, params, key, who, except }) = Self::plan(event) else {
            return Ok(());
        };
        let notification = Notification::new(kind.key(), Recipient::TenantAdmins, params, key)
            .reason(Reason::Role);
        match who {
            Some(who) => tell(&self.0, &event.tenant, who, except, notification).await,
            None => self.0.notify(&event.tenant, notification).await.map(|_| ()),
        }
    }
}
