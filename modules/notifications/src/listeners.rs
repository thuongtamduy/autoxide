//! Tin cho event của module khác mà người nhận phải biết dù không mở ứng dụng:
//!
//! - `auth.password_changed`: mail bảo mật tới chính chủ tài khoản.
//! - `privacy.request_deadline`, `privacy.breach_deadline`, `privacy.dossier_deadline`: nhắc hạn luật định tới người xử lý việc đó.
//! - `privacy.request_outcome`: báo chủ thể (tài khoản, hay địa chỉ để lại cùng yêu cầu) và người gửi thay yêu cầu của họ
//!   được gia hạn / đóng.
//! - `auth.support_access_requested`: nhân sự nền tảng xin vào dữ liệu của khách, báo người duyệt được.
//! - `privacy.request_link_requested`: chủ thể không tài khoản xin lại link yêu cầu — thư tới đúng địa chỉ người đó gõ.
//! - `privacy.request_contact_added`: địa chỉ để lại cùng yêu cầu chưa được xác nhận — thư xin xác nhận tới địa chỉ đó.
//!
//! Mỗi tin gửi trong đúng khách của event (`event.tenant`), không bao giờ sang khách khác. Event giao lại thì
//! `dedupe_key` (ID của event, hay ID yêu cầu hỗ trợ — kèm người nhận) chặn tin thứ hai.
//!
//! Người nhận nhắc hạn `privacy` chọn theo permission, không theo role (luật kiến trúc 7): người giữ
//! `privacy.requests.manage` (hạn yêu cầu của chủ thể dữ liệu) hay `privacy.breaches.manage` (hạn báo vi phạm) hay `privacy.dossiers.manage` (hạn cập nhật hồ sơ) qua
//! membership ở chính nút gốc của khách (`HolderQuery::not_inherited`, kèm role toàn quyền) — `privacy` đòi các
//! permission này ở gốc (`require_at_root`), grant ở chi nhánh không đủ, nên đúng những người xử lý được việc đó.
//! Tra qua trait kernel `PermissionHolders` (`auth` cung cấp), gửi từng người ngay trong lượt nhận event (không qua job
//! nền, để biết chắc có người nhận). Hạn luật định không bao giờ được mất, nên rơi về mọi quản trị viên của khách
//! (`Recipient::TenantAdmins`) khi: không có bên tra người giữ quyền, permission không còn khai, không ai giữ, mọi người
//! giữ đều bị bỏ (tài khoản vừa xoá…), hay bên tra từ chối (khách tạm khoá, khách đã xoá). Lỗi tạm (database, bảo
//! trì) trả về để event giao lại. Giao lại không gửi trùng: khoá tin mỗi người `<event>:<id event>:<user id>`, cùng
//! dạng với nhánh quản trị viên; riêng khi nhóm vừa đổi từ có người sang không ai giữa hai lần giao, quản trị viên
//! nhận thêm một tin (thừa còn hơn mất hạn). Tối đa [`MAX_HOLDERS`] người (hay
//! `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` nếu nhỏ hơn).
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
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::unstable::access::{HolderKind, HolderQuery};
use autoxide_privacy::api::RequestLinkReply;

use crate::api::{Notification, NotificationKind, Reason, Recipient};
use crate::group::PAGE;
use crate::registry;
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
/// Trần số người giữ quyền nhận một nhắc hạn (thấp hơn nữa nếu `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` thấp hơn).
/// Gửi ngay trong lượt nhận event, mà mọi bên nhận một event dùng chung quỹ thời gian của bộ phát: giữ nhỏ để không
/// làm trễ webhook / audit. Người xử lý dữ liệu cá nhân của một khách thường chỉ vài người.
const MAX_HOLDERS: u32 = 100;

/// Mốc thời gian trong payload (RFC 3339) viết cho người đọc: `2026-12-10 08:00` (UTC); đọc không được thì để nguyên.
fn readable(value: &Value) -> String {
    let raw = value.as_str().unwrap_or_default();
    Timestamp::parse_rfc3339(raw).map_or_else(|_| raw.to_owned(), |at| at.format("%Y-%m-%d %H:%M"))
}

/// Chữ tự do người khác gõ (lý do, tên) viết trên một dòng, tối đa `max` ký tự: xuống dòng hay ký tự điều khiển thành
/// dấu cách, để chữ đó không tách thành đoạn riêng trông như câu của hệ thống trong mail.
fn one_line(value: &Value, max: usize) -> String {
    let raw = value.as_str().unwrap_or_default();
    let words: Vec<&str> = raw
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ").chars().take(max).collect()
}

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
        let Some(user) = event
            .subject
            .as_deref()
            .and_then(|subject| subject.strip_prefix("auth.user:"))
            .and_then(|id| id.parse::<Uuid>().ok())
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
        let (kind, field, permission): (NotificationKind, &str, &str) =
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
        if to_holders(&self.0, &event.tenant, permission, &notification).await? {
            return Ok(());
        }
        self.0.notify(&event.tenant, notification).await?;
        Ok(())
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

/// Gửi `notification` tới từng người giữ `permission` ở gốc của khách, ngay trong lượt nhận event (không qua job nền:
/// biết chắc có ai nhận trước khi bỏ đường rơi về quản trị viên). `true`: ít nhất một người có tin (vừa ghi, hay đã
/// có từ lần giao trước); `false`: không có bên tra, không ai giữ, mọi người giữ đều bị bỏ, hay bên tra từ chối — người
/// gọi gửi quản trị viên thay. Lỗi tạm (database, bảo trì…) trả về để event giao lại.
async fn to_holders(
    service: &NotificationsService,
    tenant: &TenantContext,
    permission: &str,
    notification: &Notification,
) -> Result<bool, Error> {
    let Some(holders) = &service.holders else {
        return Ok(false);
    };
    // Permission không còn khai (module nguồn đổi tên mà quên sửa ở đây): không tra được → quản trị viên.
    let Some(declared) = service.permissions.iter().find(|p| p.name() == permission).copied()
    else {
        tracing::warn!(
            permission,
            "notice for permission holders: permission not declared, sent to tenant admins"
        );
        return Ok(false);
    };
    // Gốc của khách (ID = ID khách), chỉ grant từ membership ở chính gốc (và role toàn quyền): đúng những người
    // `require_at_root` của `privacy` / `auth` cho qua. Không `not_inherited` thì permission không theo nút (như của `privacy`)
    // tính cả grant ở chi nhánh — người đó nhận nhắc mà mở yêu cầu thì bị 403.
    let query = HolderQuery::new(declared, root_of(tenant.id())).not_inherited();
    let max = service.config.group_max_recipients.min(MAX_HOLDERS);
    let mut reached: u32 = 0;
    let mut delivered = false;
    let mut request = PageRequest::first(PAGE.min(max), Order::Asc);
    loop {
        let page = match holders.holders(tenant, &query, &request).await {
            Ok(page) => page,
            // Bên tra từ chối hẳn (khách tạm khoá → `tenant_suspended`, khách / đơn vị không có, truy vấn sai):
            // giao lại cũng vậy, nên quản trị viên nhận thay — hạn luật định không được mất.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Validation | ErrorKind::NotFound | ErrorKind::Forbidden
                ) =>
            {
                tracing::warn!(
                    permission,
                    code = error.code(),
                    "notice for permission holders: holder lookup refused, sent to tenant admins"
                );
                return Ok(delivered);
            }
            Err(error) => return Err(error),
        };
        for holder in page.data.iter().filter(|holder| holder.kind == HolderKind::Person) {
            let mut one = notification.clone();
            one.recipient = Recipient::User(holder.user_id);
            // Cùng dạng khoá với nhánh quản trị viên của `notify`: người vừa là quản trị viên vừa giữ quyền không nhận
            // hai lần khi lần giao lại rơi sang nhánh kia.
            one.dedupe_key = format!("{}:{}", notification.dedupe_key, holder.user_id);
            match service.notify(tenant, one).await {
                Ok(outcome) => delivered |= !outcome.message_ids.is_empty(),
                // Lỗi của riêng người này (tài khoản vừa xoá…): bỏ người đó, không kẹt cả nhóm.
                Err(error)
                    if matches!(error.kind(), ErrorKind::Validation | ErrorKind::NotFound) =>
                {
                    tracing::warn!(
                        user_id = %holder.user_id,
                        code = error.code(),
                        "notice for permission holders skipped a holder"
                    );
                }
                Err(error) => return Err(error),
            }
        }
        reached = reached.saturating_add(u32::try_from(page.data.len()).unwrap_or(u32::MAX));
        let (Some(_), Some(last)) = (&page.pagination.next_cursor, page.data.last()) else {
            return Ok(delivered);
        };
        if reached >= max {
            tracing::warn!(
                permission,
                max,
                "notice for permission holders stopped at its most holders"
            );
            return Ok(delivered);
        }
        request = PageRequest::first(PAGE.min(max - reached), Order::Asc).after(last.user_id);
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
        if to_holders(&self.0, &event.tenant, SUPPORT_ACCESS_APPROVE, &notification).await? {
            return Ok(());
        }
        self.0.notify(&event.tenant, notification).await?;
        Ok(())
    }
}

/// Permission duyệt yêu cầu hỗ trợ của `auth` (người duyệt cần nó ở gốc của khách).
const SUPPORT_ACCESS_APPROVE: &str = "auth.support_access.approve";
