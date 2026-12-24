//! Tin cho event của module khác mà người nhận phải biết dù không mở ứng dụng:
//!
//! - `auth.password_changed`: mail bảo mật tới chính chủ tài khoản.
//! - `privacy.request_deadline`, `privacy.breach_deadline`, `privacy.dossier_deadline`: nhắc hạn luật định tới người xử lý việc đó.
//! - `privacy.request_outcome`: báo chủ thể (tài khoản, hay địa chỉ để lại cùng yêu cầu) và người gửi thay yêu cầu của họ
//!   được gia hạn / đóng.
//! - `privacy.request_updated` / `privacy.request_submitted`: yêu cầu của chủ thể dữ liệu vừa giao cho ai thì báo đúng người đó.
//! - `auth.support_access_requested`: nhân sự nền tảng xin vào dữ liệu của khách, báo người duyệt được.
//! - `privacy.request_link_requested`: chủ thể không tài khoản xin lại link yêu cầu — thư tới đúng địa chỉ người đó gõ.
//! - `privacy.request_contact_added`: địa chỉ để lại cùng yêu cầu chưa được xác nhận — thư xin xác nhận tới địa chỉ đó.
//!
//! Mỗi tin gửi trong đúng khách của event (`event.tenant`), không bao giờ sang khách khác. Event giao lại thì
//! `dedupe_key` (ID của event, hay ID yêu cầu hỗ trợ — kèm người nhận) chặn tin thứ hai.
//!
//! Người nhận nhắc hạn `privacy` chọn theo permission, không theo role (luật kiến trúc 7): người giữ
//! `privacy.requests.manage` (hạn yêu cầu của chủ thể dữ liệu) hay `privacy.breaches.manage` (hạn báo vi phạm) hay
//! `privacy.dossiers.manage` (hạn cập nhật hồ sơ) qua membership ở chính nút gốc của khách — `privacy` đòi các permission này ở
//! gốc (`require_at_root`), grant ở chi nhánh không đủ, nên đúng những người xử lý được việc đó. Cách tra, trần số người và
//! lúc rơi về quản trị viên: [`crate::responsible`] (hạn luật định không bao giờ được mất).
//!
//! Yêu cầu hỗ trợ (`auth.support_access_requested`) gửi người giữ `auth.support_access.approve` ở gốc khách (người
//! duyệt được), theo cùng đường người giữ quyền ở trên; không ai giữ thì về mọi quản trị viên của khách.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::time::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use autoxide_kernel::error::ErrorKind;
use autoxide_privacy::api::RequestLinkReply;

use crate::api::{Notification, NotificationKind, Reason, Recipient};
use crate::registry;
use crate::responsible::{Responsible, one_line, readable, subject_id, tell, tell_person, uuid_of};
use crate::service::NotificationsService;

/// Event của module `auth`: mật khẩu của một tài khoản vừa đổi (`subject` = `auth.user:<id>`).
pub(crate) const PASSWORD_CHANGED: &str = "auth.password_changed";
/// Event của module `auth`: nhân sự nền tảng xin vào dữ liệu của khách.
pub(crate) const SUPPORT_ACCESS_REQUESTED: &str = "auth.support_access_requested";
/// Event của module `privacy`: yêu cầu của chủ thể dữ liệu sắp / đã quá hạn.
pub(crate) const REQUEST_DEADLINE: &str = "privacy.request_deadline";
/// Event của module `privacy`: việc báo vi phạm dữ liệu cá nhân sắp / đã quá hạn.
pub(crate) const BREACH_DEADLINE: &str = "privacy.breach_deadline";

/// Event của module `privacy`: hồ sơ đánh giá tác động đã nộp phải cập nhật, hạn sắp tới / đã qua.
pub(crate) const DOSSIER_DEADLINE: &str = "privacy.dossier_deadline";
/// Event của module `privacy`: yêu cầu của chủ thể dữ liệu vừa ghi / vừa đổi (`after.assignee_id`: người xử lý).
pub(crate) const REQUEST_SUBMITTED: &str = "privacy.request_submitted";
pub(crate) const REQUEST_UPDATED: &str = "privacy.request_updated";
/// Event của module `privacy`: yêu cầu của chủ thể được gia hạn hay đóng.
pub(crate) const REQUEST_OUTCOME: &str = autoxide_privacy::api::REQUEST_OUTCOME;

/// Event của module `privacy`: chủ thể không tài khoản xin lại link yêu cầu bằng email.
pub(crate) const REQUEST_LINK_REQUESTED: &str = autoxide_privacy::api::REQUEST_LINK_REQUESTED;
pub(crate) const REQUEST_CONTACT_ADDED: &str = autoxide_privacy::api::REQUEST_CONTACT_ADDED;

/// Permission của module `privacy` cho người xử lý yêu cầu của chủ thể dữ liệu. Viết thẳng tên (không phụ thuộc phần
/// riêng của `privacy`): tên đổi mà quên sửa ở đây thì permission không còn khai → rơi về quản trị viên, không mất tin.
const REQUESTS_MANAGE: &str = "privacy.requests.manage";
/// Permission của module `privacy` cho người ghi nhận và báo vi phạm dữ liệu cá nhân.
const BREACHES_MANAGE: &str = "privacy.breaches.manage";
/// Permission của module `privacy` cho người soạn và cập nhật hồ sơ đánh giá tác động.
const DOSSIERS_MANAGE: &str = "privacy.dossiers.manage";
/// Địa chỉ để lại cùng một yêu cầu (`privacy`) cần chủ nhân xác nhận: hỏi `privacy` địa chỉ và token NGAY LÚC GỬI qua
/// `ContactConfirmations` (event chỉ mang ID yêu cầu), rồi gửi thư xin xác nhận tới đúng địa chỉ đó. `privacy` trả `None`
/// (đã xác nhận / xoá, quá hạn mức, module tắt) thì thôi. Giao lại event không gửi trùng: khoá tin theo ID yêu cầu.
pub(crate) struct PrivacyContactListener {
    pub service: Arc<NotificationsService>,
    pub confirmations:
        autoxide_kernel::module::Later<dyn autoxide_privacy::api::ContactConfirmations>,
}

#[autoxide_kernel::async_trait]
impl EventHandler for PrivacyContactListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(request_id) = autoxide_privacy::api::request_contact_id(event) else {
            return Ok(());
        };
        let Some(confirmations) = self.confirmations.get()? else {
            return Ok(());
        };
        let Some(mail) = confirmations.contact_confirmation(&event.tenant, request_id).await?
        else {
            return Ok(());
        };
        let expires_at = mail.expires_at.format("%Y-%m-%d %H:%M");
        let (kind, params) = match &mail.link {
            Some(link) => (
                registry::PRIVACY_CONTACT_CONFIRM,
                json!({"page": link, "expires_at": expires_at, "request": request_id}),
            ),
            None => (
                registry::PRIVACY_CONTACT_CONFIRM_TOKEN,
                json!({"token": mail.token, "expires_at": expires_at, "request": request_id}),
            ),
        };
        let mut notification = Notification::new(
            kind.key(),
            Recipient::Email(mail.email),
            params,
            format!("{REQUEST_CONTACT_ADDED}:{request_id}"),
        )
        .reason(Reason::Security);
        if let Some(locale) = mail.locale {
            notification = notification.locale(locale);
        }
        match self.service.notify(&event.tenant, notification).await {
            Ok(_) => Ok(()),
            // Địa chỉ `privacy` nhận mà bên gửi thư không nhận: giao lại cũng vậy — bỏ, không thử lại mãi. Không ghi địa chỉ.
            Err(error) if error.kind() == ErrorKind::Validation => {
                tracing::warn!(%request_id, code = error.code(), "privacy contact confirmation not mailed: address refused");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// Chủ thể không tài khoản xin lại link yêu cầu (`privacy`): hỏi `privacy` địa chỉ và token NGAY LÚC GỬI qua
/// `RequestLinks` (event chỉ mang ID, không địa chỉ, không token), rồi gửi thư tới đúng địa chỉ đó — link khi địa chỉ
/// khớp chủ thể, thư "không có hồ sơ" khi không. `privacy` trả `None` (lần xin đã quá một ngày hay đã dọn, module tắt)
/// thì thôi. Giao lại event không gửi trùng: khoá tin theo
/// `link_id` (token sinh lại ở lần giao sau không được dùng vì đã có dấu "đã gửi" — `crate::private_mail`).
pub(crate) struct PrivacyRequestLinkListener {
    pub service: Arc<NotificationsService>,
    pub links: autoxide_kernel::module::Later<dyn autoxide_privacy::api::RequestLinks>,
}

#[autoxide_kernel::async_trait]
impl EventHandler for PrivacyRequestLinkListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(link_id) = autoxide_privacy::api::request_link_id(event) else {
            return Ok(());
        };
        let Some(links) = self.links.get()? else {
            return Ok(());
        };
        // Lỗi khi hỏi `privacy` (chỉ nhánh khớp còn bước có thể lỗi: token, trang nhận link): chỉ ghi log trung tính, không
        // để event giao lại — kết quả giao (lỗi, số lần thử, hàng chết) không được khác nhau theo địa chỉ có khớp hồ sơ
        // không; thư mất thì người xin bấm xin lại.
        let reply = match links.request_link_mail(&event.tenant, link_id).await {
            Ok(Some(reply)) => reply,
            Ok(None) => return Ok(()),
            Err(error) => {
                tracing::warn!(%link_id, code = error.code(), "privacy request link mail not prepared");
                return Ok(());
            }
        };
        // Khớp hay không, đúng một thư riêng tư tới địa chỉ người xin gõ, cùng khoá chống trùng: hai trường hợp để lại cùng
        // dấu vết (hàng đợi thư, dấu "đã gửi").
        let (kind, params, email, locale) = match reply {
            RequestLinkReply::Link(mail) => {
                let expires_at = mail.expires_at.format("%Y-%m-%d %H:%M");
                let (kind, params) = match &mail.link {
                    Some(link) => (
                        registry::PRIVACY_REQUEST_LINK,
                        json!({"page": link, "expires_at": expires_at}),
                    ),
                    None => (
                        registry::PRIVACY_REQUEST_TOKEN,
                        json!({"token": mail.token, "expires_at": expires_at}),
                    ),
                };
                (kind, params, mail.email, mail.locale)
            }
            RequestLinkReply::NoRecords(none) => {
                (registry::PRIVACY_REQUEST_NONE, json!({}), none.email, none.locale)
            }
            // Loại trả lời mới của `privacy` mà bản này chưa biết: không gửi gì.
            _ => return Ok(()),
        };
        let notification = Notification::new(
            kind.key(),
            Recipient::Email(email),
            params,
            format!("{REQUEST_LINK_REQUESTED}:{link_id}"),
        )
        .locale(locale)
        .reason(Reason::Security);
        match self.service.notify(&event.tenant, notification).await {
            Ok(_) => Ok(()),
            // Địa chỉ `privacy` nhận mà bên gửi thư không nhận (luật kiểm email chặt hơn): giao lại cũng vậy — bỏ, không
            // để event thử lại mãi. Không ghi địa chỉ vào log.
            Err(error) if error.kind() == ErrorKind::Validation => {
                tracing::warn!(%link_id, code = error.code(), "privacy request link not mailed: address refused");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// Mật khẩu đổi: mail bảo mật tới chính chủ tài khoản (kể cả khi quản trị viên đặt lại giúp). Tài khoản đã xoá
/// (không còn tìm thấy) thì bỏ qua; tài khoản bị khoá không có địa chỉ mail nên không gửi.
pub(crate) struct PasswordChangedListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for PasswordChangedListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = subject_id(event, "auth.user:").and_then(|id| id.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        let Some(users) = &self.0.users else {
            return Ok(());
        };
        let Some(account) = users.find(&event.tenant, user).await? else {
            return Ok(());
        };
        let notification = Notification::new(
            registry::PASSWORD_CHANGED.key(),
            Recipient::User(user),
            json!({
                "account": account.email,
                "changed_at": event.occurred_at.format("%Y-%m-%d %H:%M"),
            }),
            format!("password_changed:{}", event.id),
        );
        self.0.notify(&event.tenant, notification).await?;
        Ok(())
    }
}

/// Hạn của module `privacy` sắp tới / đã qua: người giữ permission xử lý việc đó ở gốc của khách nhận một tin (trong
/// ứng dụng và email); không có ai thì mọi quản trị viên của khách.
pub(crate) struct PrivacyDeadlineListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for PrivacyDeadlineListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let payload = &event.payload;
        let overdue = payload["overdue"].as_bool().unwrap_or(false);
        let (kind, field, permission): (NotificationKind, &str, &'static str) =
            match (event.name.as_str(), overdue) {
                (REQUEST_DEADLINE, false) => {
                    (registry::PRIVACY_REQUEST_DUE_SOON, "request", REQUESTS_MANAGE)
                }
                (REQUEST_DEADLINE, true) => {
                    (registry::PRIVACY_REQUEST_OVERDUE, "request", REQUESTS_MANAGE)
                }
                (BREACH_DEADLINE, false) => {
                    (registry::PRIVACY_BREACH_DUE_SOON, "breach", BREACHES_MANAGE)
                }
                (BREACH_DEADLINE, true) => {
                    (registry::PRIVACY_BREACH_OVERDUE, "breach", BREACHES_MANAGE)
                }
                (DOSSIER_DEADLINE, false) => {
                    (registry::PRIVACY_DOSSIER_DUE_SOON, "dossier", DOSSIERS_MANAGE)
                }
                (DOSSIER_DEADLINE, true) => {
                    (registry::PRIVACY_DOSSIER_OVERDUE, "dossier", DOSSIERS_MANAGE)
                }
                _ => return Ok(()),
            };
        let mut params = serde_json::Map::new();
        params.insert("due_at".to_owned(), json!(readable(&payload["due_at"])));
        params.insert(field.to_owned(), payload["id"].clone());
        let notification = Notification::new(
            kind.key(),
            Recipient::TenantAdmins,
            Value::Object(params),
            format!("{}:{}", event.name, event.id),
        )
        .reason(Reason::Role);
        tell(&self.0, &event.tenant, Responsible::at_root(permission), None, notification).await
    }
}

/// Yêu cầu của chủ thể dữ liệu vừa giao cho một người (hay chuyển sang người khác): báo người đó, trừ khi họ tự nhận. Đổi
/// thứ khác của yêu cầu, hay yêu cầu đã đóng, thì thôi. Tin chỉ nêu ID và hạn, không nội dung, không tên chủ thể.
pub(crate) struct PrivacyRequestAssignedListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for PrivacyRequestAssignedListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let (before, after) = (&event.payload["before"], &event.payload["after"]);
        let Some(assignee) = uuid_of(&after["assignee_id"]) else {
            return Ok(());
        };
        if uuid_of(&before["assignee_id"]) == Some(assignee)
            || event.actor.user_id == Some(assignee)
            || !after["closed_at"].is_null()
        {
            return Ok(());
        }
        let notification = Notification::new(
            registry::PRIVACY_REQUEST_ASSIGNED.key(),
            Recipient::User(assignee),
            json!({"request": after["id"], "due_at": readable(&after["due_at"])}),
            format!("privacy_request_assigned:{}", event.id),
        )
        .reason(Reason::Assigned);
        tell_person(&self.0, &event.tenant, assignee, notification).await
    }
}

/// Yêu cầu của chủ thể dữ liệu được gia hạn hay đóng (`privacy.request_outcome`): báo chính người đó — luật bắt báo lý do
/// gia hạn và kết quả (Nghị định 356/2025/NĐ-CP Điều 5; căn cứ đầy đủ ở `docs/DECISIONS.md`). Event chỉ mang ID, hạn, giờ
/// đóng, không mang lý do hay chữ tự do: tin trỏ về yêu cầu, người nhận đọc lý do / căn cứ ở đó, không qua email. Khoá
/// chống trùng theo yêu cầu + kết quả, không theo ID event: giao lại, hay hai event cùng kết quả, không gửi hai lần.
///
/// Hai đường, đủ cho cả ba loại người nhận:
/// - chủ thể có tài khoản (`user_id`): tin trong ứng dụng và email của tài khoản;
/// - chủ thể không tài khoản, hay cha mẹ / người giám hộ gửi thay (`guardian_relation`): thư tới địa chỉ họ để lại với
///   yêu cầu, hỏi `privacy` qua `OutcomeRecipients` NGAY LÚC GỬI (event không mang địa chỉ; `privacy` xoá địa chỉ một
///   ngày sau khi yêu cầu đóng nên trả `None` thì thôi). Địa chỉ không vào log.
pub(crate) struct PrivacyOutcomeListener {
    pub service: Arc<NotificationsService>,
    pub recipients: autoxide_kernel::module::Later<dyn autoxide_privacy::api::OutcomeRecipients>,
}

#[autoxide_kernel::async_trait]
impl EventHandler for PrivacyOutcomeListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(outcome) = autoxide_privacy::api::request_outcome(event) else {
            return Ok(());
        };
        let request = outcome.request_id;
        let kind = match outcome.outcome.as_str() {
            "extended" => registry::PRIVACY_OUTCOME_EXTENDED,
            "completed" => registry::PRIVACY_OUTCOME_COMPLETED,
            _ => registry::PRIVACY_OUTCOME_REJECTED,
        };
        let params = json!({
            "request": request,
            "due_at": outcome.due_at.format("%Y-%m-%d %H:%M"),
            "closed_at": outcome.closed_at.map_or_else(String::new, |at| at.format("%Y-%m-%d %H:%M")),
        });
        let key = format!("{REQUEST_OUTCOME}:{request}:{}", outcome.outcome);

        if let Some(user) = outcome.user_id {
            // Tài khoản đã xoá (hay thuộc khách khác: tra theo đúng khách của event): không còn ai để báo. Chỉ bỏ trường
            // hợp này; lỗi khác (loại tin, khoá, tham số sai) là lỗi lập trình và phải trả về, không để tin luật định
            // mất lặng lẽ.
            if let Some(users) = &self.service.users
                && users.find(&event.tenant, user).await?.is_some()
            {
                let notification = Notification::new(
                    kind.key(),
                    Recipient::User(user),
                    params.clone(),
                    key.clone(),
                )
                .reason(Reason::Security);
                self.service.notify(&event.tenant, notification).await?;
            }
        }
        if outcome.user_id.is_some() && outcome.guardian_relation.is_none() {
            return Ok(());
        }
        // Người không tài khoản, hay người gửi thay: địa chỉ họ để lại với yêu cầu.
        let Some(recipients) = self.recipients.get()? else {
            tracing::info!(%request, "request outcome: privacy gives no address, nobody to mail");
            return Ok(());
        };
        let Some(recipient) = recipients.outcome_recipient(&event.tenant, request).await? else {
            tracing::info!(%request, "request outcome: no address kept for this request");
            return Ok(());
        };
        let mut notification = Notification::new(
            kind.key(),
            Recipient::Email(recipient.email),
            params,
            format!("{key}:contact"),
        )
        .reason(Reason::Security);
        if let Some(locale) = recipient.locale {
            notification = notification.locale(locale);
        }
        match self.service.notify(&event.tenant, notification).await {
            Ok(_) => Ok(()),
            // Địa chỉ `privacy` nhận mà bên gửi thư không nhận: giao lại cũng vậy — bỏ, không để event thử lại mãi.
            Err(error) if error.kind() == ErrorKind::Validation => {
                tracing::warn!(%request, code = error.code(), "request outcome not mailed: address refused");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// Nhân sự nền tảng xin vào dữ liệu của khách: mỗi người giữ `auth.support_access.approve` ở gốc của khách (đúng những
/// người `auth` cho duyệt) nhận một tin; không có bên tra người giữ quyền hay không ai giữ thì quản trị viên. Khoá chống trùng
/// theo ID yêu cầu, không theo ID event: `auth` có thể ghi event này hai lần cho cùng một yêu cầu (job mở yêu cầu duyệt
/// chạy lại giữa hai transaction).
pub(crate) struct SupportRequestListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for SupportRequestListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let request = &event.payload["after"];
        // Yêu cầu đã hết hạn (event tới muộn): không còn gì để duyệt.
        let expires_at =
            request["expires_at"].as_str().and_then(|raw| Timestamp::parse_rfc3339(raw).ok());
        if expires_at.is_some_and(|at| at <= Timestamp::now()) {
            return Ok(());
        }
        let key = request["request_id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok())
            .map_or_else(|| event.id.to_string(), |id| id.to_string());
        let mut ticket = one_line(&request["ticket_reference"], 100);
        if ticket.is_empty() {
            "-".clone_into(&mut ticket);
        }
        let notification = Notification::new(
            registry::SUPPORT_ACCESS_REQUESTED.key(),
            Recipient::TenantAdmins,
            json!({
                "staff": one_line(&request["staff_name"], 200),
                "scope": one_line(&request["scope"], 20),
                "hours": request["hours"].as_i64().unwrap_or_default(),
                "reason": one_line(&request["reason"], 500),
                "ticket": ticket,
                "expires_at": readable(&request["expires_at"]),
            }),
            format!("support_access_requested:{key}"),
        )
        .reason(Reason::Role);
        let who = Responsible::at_root(SUPPORT_ACCESS_APPROVE);
        tell(&self.0, &event.tenant, who, None, notification).await
    }
}

/// Permission duyệt yêu cầu hỗ trợ của `auth` (người duyệt cần nó ở gốc của khách).
const SUPPORT_ACCESS_APPROVE: &str = "auth.support_access.approve";
