//! Service của module `notifications`: lỗi chung, chọn kênh và ghi tin vào hàng đợi (`notify`). Gửi
//! thật ở [`crate::delivery`]; hộp thư, tuỳ chọn, đăng ký đẩy ở [`crate::me`]; mẫu ở
//! [`crate::templates`]; thông báo của nền tảng ở [`crate::platform`].

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;
use std::sync::Arc;

use autoxide_auth::api::{TenantAdmins, Users};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::push::{MobilePushSender, WebPushSender};
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::tenancy::{TenantAdmin, TenantDirectory};
use autoxide_kernel::unstable::throttle::Throttle;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{
    Category, Channel, Notification, NotificationKind, Outcome, Reason, Recipient, SkipReason,
    Skipped,
};
use crate::config::NotificationsConfig;
use crate::entity::{DeviceToken, Message, Preference, PushSubscription};
use crate::manual_email::ManualEmail;
use crate::registry::Kinds;

/// Số điện thoại `raw` ở dạng E.164. `country`: mã nước gọi cho số viết dạng trong nước
/// (`AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE`); `None`: chỉ nhận số quốc tế (`+…`, `00…`) — core không đoán nước.
pub(crate) fn parse_phone(raw: &str, country: Option<&str>) -> Option<PhoneNumber> {
    match country {
        Some(country) => PhoneNumber::parse(raw, country),
        None => {
            let trimmed = raw.trim();
            // `PhoneNumber::parse` cần một mã nước cho số không `+`; không có thì chỉ đưa số quốc tế vào.
            (trimmed.starts_with('+') || trimmed.starts_with("00"))
                .then(|| PhoneNumber::parse(trimmed, "0"))
                .flatten()
        }
    }
}

pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Số lần chạy tối đa của job gửi một tin; hết lượt mà vẫn lỗi tạm thời thì tin thành `failed`.
pub(crate) const DELIVER_ATTEMPTS: i32 = 10;

/// Job gửi một tin (payload chỉ ID).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Deliver {
    pub message_id: Uuid,
}

impl Job for Deliver {
    const KIND: &'static str = "notifications.deliver";
}

/// Job gửi mail tổng hợp các email đang gom của một người; mỗi email gom một job (tới hạn cùng lượt gom).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SendDigest {
    pub user_id: Uuid,
    /// Email gom sinh ra job này: đã đi trong mail tổng hợp của job khác thì job này không làm gì.
    pub message_id: Uuid,
}

impl Job for SendDigest {
    const KIND: &'static str = "notifications.digest";
}

/// Tuỳ chọn job gửi tin `id`: một job mỗi tin, chạy từ `run_at` (giờ yên lặng) nếu có.
pub(crate) fn deliver_options(id: Uuid, run_at: Option<Timestamp>) -> EnqueueOptions {
    let options = EnqueueOptions::default()
        .unique_key(format!("deliver:{id}"))
        .max_attempts(DELIVER_ATTEMPTS);
    match run_at {
        Some(at) => options.run_at(at),
        None => options,
    }
}

pub(crate) struct NotificationsService {
    /// Cửa sang khách khác (chỉ với lý do khai ở `cross_tenant`): khách nền tảng và mọi khách của thông báo nền
    /// tảng, khách mà `Notifier::notify` nêu bằng ID.
    pub directory: TenantDirectory,
    pub outbox: Outbox,
    pub jobs: JobQueue,
    pub kinds: Arc<Kinds>,
    pub translations: Translations,
    pub config: NotificationsConfig,
    pub throttle: Throttle,
    pub secret: Option<SecretKey>,
    pub users: Option<Arc<dyn Users>>,
    pub admins: Option<Arc<dyn TenantAdmins>>,
    /// Ai giữ permission X ở đơn vị Y (module `auth`); không có thì gửi theo nhóm báo lỗi (`crate::group`).
    pub holders: Option<Arc<dyn autoxide_kernel::unstable::access::PermissionHolders>>,
    /// Danh mục permission của mọi module: đổi tên permission người gọi nêu thành khai báo của nó.
    pub permissions: autoxide_kernel::unstable::access::PermissionCatalog,
    pub tenants: Option<Arc<TenantAdmin>>,
    pub mailer: Option<Arc<dyn Mailer>>,
    pub sms: Option<Arc<dyn SmsSender>>,
    pub web_push: Option<Arc<dyn WebPushSender>>,
    pub mobile_push: Option<Arc<dyn MobilePushSender>>,
    /// File của module `files` (đính kèm email gửi tay); không có thì email gửi tay không đính kèm được.
    pub files: Option<Arc<dyn autoxide_files::api::Files>>,
    /// Kiểm trước một thư theo luật của module `mail` (giới hạn, file) lúc nhận yêu cầu email gửi tay.
    pub mail_check: Option<Arc<dyn autoxide_mail::api::MailCheck>>,
    /// Sổ đồng ý của module `privacy` (đăng ký SAU `notifications`, nên điền muộn); không có thì loại tin cần đồng ý
    /// không gửi ai (`crate::consent`).
    pub consents: autoxide_kernel::module::Later<dyn autoxide_privacy::api::Consents>,
    /// Bộ dựng mẫu của kernel (mẫu khách tự soạn).
    pub templates: autoxide_kernel::unstable::template::TemplateEngine,
    /// Giới hạn gửi thử mẫu mỗi người mỗi giờ.
    pub test_throttle: Throttle,
    /// Kiểm link người gọi đưa vào; đổi link tương đối thành link đầy đủ cho kênh ngoài.
    pub links: crate::link::Links,
    /// Gói của khách: link huỷ nhận (khách lấy từ token) không ghi vào khách chỉ đọc.
    pub entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
}

// ---- Lỗi -----------------------------------------------------------------------------------------

pub(crate) fn kind_unknown(kind: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.kind_unknown",
        "There is no notification kind `{kind}`; see `GET /api/v1/notifications/kinds`.",
    )
    .with_param("kind", kind)
}

pub(crate) fn recipient_unknown() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.recipient_unknown",
        "There is no user with this id in the tenant.",
    )
}

pub(crate) fn message_not_found() -> Error {
    Error::not_found("notifications.message_not_found", "There is no such message.")
}

/// Thông báo có giá trị hợp lệ: khoá chống trùng, link, tham số.
pub(crate) fn check_notification(
    links: &crate::link::Links,
    notification: &Notification,
) -> Result<(), Error> {
    let problems = notification_problems(links, notification);
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Lỗi giá trị của thông báo (khoá chống trùng, link, tham số), để bên gọi gom với lỗi khác.
pub(crate) fn notification_problems(
    links: &crate::link::Links,
    notification: &Notification,
) -> Vec<FieldError> {
    let mut problems = Vec::new();
    if notification.dedupe_key.trim().is_empty() || notification.dedupe_key.len() > 160 {
        problems.push(FieldError::new("dedupe_key", "length", "must be 1 to 160 characters"));
    }
    // `~…`: khoá máy chủ tự dựng (tin từng người của lần gửi theo nhóm), người gọi không được đặt.
    if notification.dedupe_key.starts_with('~') {
        problems.push(FieldError::new(
            "dedupe_key",
            "reserved",
            "must not start with `~` (kept for keys the server makes)",
        ));
    }
    if let Some(link) = &notification.link
        && !links.valid(link)
    {
        problems.push(FieldError::new(
            "link",
            "invalid",
            "must be a path starting with `/`, or an https URL on this site's host or a host in AUTOXIDE_NOTIFICATIONS_LINK_HOSTS, at most 2000 characters",
        ));
    }
    if !(notification.params.is_object() || notification.params.is_null())
        || notification.params.to_string().len() > 10_000
    {
        problems.push(FieldError::new(
            "params",
            "invalid",
            "must be an object of at most 10000 bytes",
        ));
    }
    problems
}

/// Lý do bỏ qua từ cột `skip_reason`.
pub(crate) fn parse_skip_reason(raw: &str) -> Option<SkipReason> {
    [
        SkipReason::PreferenceOff,
        SkipReason::NoAddress,
        SkipReason::ChannelDisabled,
        SkipReason::Throttled,
        SkipReason::NoConsent,
    ]
    .into_iter()
    .find(|reason| reason.as_str() == raw)
}

/// Kết quả từ các dòng tin của một thông báo.
fn outcome_of(rows: &[Message]) -> Outcome {
    let mut outcome = Outcome::default();
    for row in rows {
        let channel = Channel::parse(&row.channel);
        match (row.status.as_str(), channel, parse_skip_reason(&row.skip_reason)) {
            ("skipped", Some(channel), Some(reason)) => {
                outcome.skipped.push(Skipped { channel, reason });
            }
            _ => outcome.message_ids.push(row.id),
        }
    }
    outcome
}

/// Các dòng tin của một thông báo (theo loại, người nhận và khoá chống trùng: khoá chỉ duy nhất trong một loại và một
/// người nhận), đọc trong transaction ghi.
async fn messages_of(
    transaction: &TenantTx,
    kind: &str,
    recipient_key: &str,
    dedupe_key: &str,
) -> Result<Vec<Message>, Error> {
    transaction
        .find::<Message>()
        .filter(Message::KIND.eq(kind.to_owned()))
        .filter(Message::DEDUPE_KEY.eq(dedupe_key.to_owned()))
        .filter(Message::RECIPIENT_KEY.eq(recipient_key.to_owned()))
        .all()
        .await
}

/// Khoá người nhận của người dùng `user` (cột `recipient_key`, khoá giới hạn mỗi giờ).
pub(crate) fn user_key(user: Uuid) -> String {
    format!("user:{user}")
}

/// Khoá người nhận của địa chỉ thô đã chuẩn hoá: chỉ giữ bản băm (SHA-256), không giữ địa chỉ đọc thẳng được; quá hạn
/// lưu job dọn (`crate::purge`) thay bản băm bằng `purged:<id>` (băm số điện thoại dò ngược được).
fn address_key(scheme: &str, normalized: &str) -> String {
    format!("{scheme}:{}", autoxide_kernel::secret::sha256(normalized))
}

/// Khoá người nhận đã chuẩn hoá của một người nhận đơn (email viết thường, số E.164; địa chỉ chỉ giữ bản băm); `None`
/// khi địa chỉ sai dạng hay là nhóm người nhận (nhóm được mở thành từng người trước khi ghi).
pub(crate) fn recipient_key(recipient: &Recipient, country: Option<&str>) -> Option<String> {
    match recipient {
        Recipient::User(id) => Some(user_key(*id)),
        Recipient::Email(raw) => {
            let email = raw.trim().to_lowercase();
            autoxide_kernel::unstable::email::is_valid(&email).then(|| address_key("email", &email))
        }
        Recipient::Phone(raw) => {
            parse_phone(raw, country).map(|phone| address_key("phone", phone.as_str()))
        }
        Recipient::TenantAdmins | Recipient::Holders(_) => None,
    }
}

/// Khoá đếm giới hạn mỗi giờ của một tin. Tin của lần gửi cho nhiều người (khoá `~admins:…`, `~group:…`) đếm ở ngăn
/// riêng của cách chọn đó: nếu chung ngăn với tin gửi thẳng, người gọi gửi cho nhóm đủ số lần rồi gửi `user_id = X`
/// sẽ thấy `throttled` đúng khi X ở trong nhóm (dò được ai là quản trị viên / ai giữ quyền).
fn throttle_key(dedupe_key: &str, recipient_key: &str) -> String {
    match dedupe_key.strip_prefix('~').and_then(|rest| rest.split_once(':')) {
        Some((selection, _)) => format!("~{selection}|{recipient_key}"),
        None => recipient_key.to_owned(),
    }
}

/// Tiền tố khoá chống trùng của tin từng quản trị viên trong lần gửi `tenant_admins`. Bắt đầu bằng `~` (người gọi không
/// đặt được), nên yêu cầu `user_id` / `email` / `phone` không bao giờ trùng khoá với tin của lần gửi cho quản trị viên:
/// kết quả của chúng không lộ ai là quản trị viên, và chúng không làm quản trị viên lỡ lần gửi `tenant_admins`.
const ADMINS_KEY_PREFIX: &str = "~admins:";

/// Người nhận đã tra: người dùng (nếu có), email, số, ngôn ngữ ưa thích.
pub(crate) struct Resolved {
    user_id: Option<Uuid>,
    pub(crate) email: Option<String>,
    phone: Option<String>,
    locale: Option<String>,
    /// Múi giờ của tài khoản (giờ yên lặng, gom tin hằng ngày).
    time_zone: Option<String>,
    /// Người nhận đã chuẩn hoá ([`recipient_key`]): khoá đếm giới hạn số tin mỗi giờ và phần người nhận của khoá chống
    /// trùng.
    pub(crate) recipient_key: String,
}

/// Một kênh đã quyết: địa chỉ và trạng thái ban đầu.
struct Planned {
    channel: Channel,
    address: Option<String>,
    skip: Option<SkipReason>,
    /// Gửi từ lúc này (giờ yên lặng).
    after: Option<Timestamp>,
    /// Giữ lại cho mail tổng hợp gửi lúc này.
    digest_at: Option<Timestamp>,
}

/// Một người nhận đã quyết kênh (phần đọc của `notify_one`), chờ ghi trong transaction.
pub(crate) struct Prepared {
    kind: NotificationKind,
    notification: Notification,
    who: Resolved,
    plans: Vec<Planned>,
    schedule: Option<crate::schedule::Schedule>,
    params: String,
    locale: &'static str,
    /// Nội dung email gửi tay đã dựng (JSON lưu, có dùng mẫu mặc định thay mẫu hỏng không).
    snapshot: Option<(String, bool)>,
}

impl NotificationsService {
    /// Ngữ cảnh của khách `id` mà module khác nêu khi gọi `Notifier::notify`.
    pub(crate) async fn tenant(
        &self,
        id: autoxide_kernel::tenancy::TenantId,
    ) -> Result<TenantContext, Error> {
        self.directory.open_other_tenant(id, &crate::cross_tenant::NOTIFIER).await
    }

    /// Gửi `notification` cho khách `tenant`: chọn kênh, ghi tin + job trong một transaction.
    pub(crate) async fn notify(
        &self,
        tenant: &TenantContext,
        mut notification: Notification,
    ) -> Result<Outcome, Error> {
        let kind =
            self.kinds.get(&notification.kind).ok_or_else(|| kind_unknown(&notification.kind))?;
        check_notification(&self.links, &notification)?;
        // Lý do nhận: bên gửi không nêu thì suy từ nhóm của loại tin và người nhận.
        if notification.reason.is_none() {
            notification.reason = Some(match (kind.category, &notification.recipient) {
                (Category::Security, _) => Reason::Security,
                (_, Recipient::TenantAdmins | Recipient::Holders(_)) => Reason::Role,
                _ => Reason::Activity,
            });
        }
        // Nhóm người giữ quyền: mở trong job nền (`crate::group`), kết quả rỗng.
        if matches!(notification.recipient, Recipient::Holders(_)) {
            self.queue_group(tenant, &kind, notification).await?;
            return Ok(Outcome::default());
        }
        if notification.recipient != Recipient::TenantAdmins {
            return self.notify_one(tenant, &kind, notification, None).await;
        }
        // Mỗi quản trị viên một thông báo (khoá chống trùng theo người nhận): chạy lại không gửi trùng ai.
        let mut outcome = Outcome::default();
        let Some(admins) = &self.admins else {
            return Ok(outcome);
        };
        for admin in admins.admins(tenant).await? {
            let mut one = notification.clone();
            one.recipient = Recipient::User(admin.id);
            one.dedupe_key = format!("{ADMINS_KEY_PREFIX}{}", notification.dedupe_key);
            let got = self.notify_one(tenant, &kind, one, None).await?;
            outcome.message_ids.extend(got.message_ids);
            outcome.skipped.extend(got.skipped);
        }
        Ok(outcome)
    }

    pub(crate) async fn resolve(
        &self,
        tenant: &TenantContext,
        recipient: &Recipient,
    ) -> Result<Resolved, Error> {
        Ok(match recipient {
            Recipient::User(id) => {
                let (email, locale, time_zone) = match &self.users {
                    Some(users) => {
                        let user = users.find(tenant, *id).await?.ok_or_else(recipient_unknown)?;
                        // Tài khoản chỉ có số điện thoại (`auth`) có email rỗng: không có hộp mail.
                        // Email chưa xác minh cũng coi như không có: địa chỉ có thể là của người khác (gõ nhầm,
                        // mạo danh lúc đăng ký) — không gửi gì tới đó, kể cả tin bảo mật. Thư phải tới được địa
                        // chỉ chưa xác minh (xác minh email, đặt lại mật khẩu, link đăng nhập) do `auth` tự gửi
                        // qua `mail`, không qua đây; link yêu cầu của `privacy` gửi tới địa chỉ thô
                        // (`Recipient::Email`), không theo tài khoản.
                        let email = (user.is_active()
                            && !user.email.is_empty()
                            && user.email_verified_at.is_some())
                        .then(|| user.email.clone());
                        (email, user.locale.clone(), user.time_zone.clone())
                    }
                    None => (None, None, None),
                };
                Resolved {
                    user_id: Some(*id),
                    email,
                    phone: None,
                    locale,
                    time_zone,
                    recipient_key: user_key(*id),
                }
            }
            Recipient::Email(raw) => {
                let email = raw.trim().to_lowercase();
                if !autoxide_kernel::unstable::email::is_valid(&email) {
                    return Err(Error::validation(vec![FieldError::new(
                        "recipient.email",
                        "invalid",
                        "must be an email address",
                    )]));
                }
                Resolved {
                    user_id: None,
                    recipient_key: address_key("email", &email),
                    email: Some(email),
                    phone: None,
                    locale: None,
                    time_zone: None,
                }
            }
            Recipient::Phone(raw) => {
                let country = self.config.phone_country_code.as_deref();
                let phone = parse_phone(raw, country).ok_or_else(|| {
                    Error::validation(vec![FieldError::new(
                        "recipient.phone",
                        "invalid",
                        "must be an international phone number, e.g. +84912345678",
                    )])
                })?;
                let phone = phone.as_str().to_owned();
                Resolved {
                    user_id: None,
                    recipient_key: address_key("phone", &phone),
                    email: None,
                    phone: Some(phone),
                    locale: None,
                    time_zone: None,
                }
            }
            Recipient::TenantAdmins | Recipient::Holders(_) => {
                return Err(Error::internal("groups of recipients are expanded before"));
            }
        })
    }

    /// Tuỳ chọn nhận của người dùng cho `kind`: (kênh → bật?) — dòng theo loại thắng dòng theo nhóm. Quyết định gửi hay
    /// bỏ: đọc bản vừa commit (`read_latest`), không bản sao có thể trễ — người vừa tắt thì không nhận nữa.
    pub(crate) async fn preferences_for(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        kind: &NotificationKind,
    ) -> Result<HashMap<String, bool>, Error> {
        let kind_target = format!("kind:{}", kind.key());
        let category_target = format!("category:{}", kind.category.as_str());
        let rows = tenant
            .db()
            .read_latest()
            .find::<Preference>()
            .filter(Preference::USER_ID.eq(user))
            .filter(Preference::TARGET.is_in([kind_target.clone(), category_target]))
            .all()
            .await?;
        let mut enabled = HashMap::new();
        for row in rows.iter().filter(|row| row.target != kind_target) {
            enabled.insert(row.channel.clone(), row.enabled);
        }
        for row in rows.iter().filter(|row| row.target == kind_target) {
            enabled.insert(row.channel.clone(), row.enabled);
        }
        Ok(enabled)
    }

    /// Kênh `channel` có bên gửi trên máy chủ này không.
    pub(crate) fn channel_available(&self, channel: Channel) -> bool {
        match channel {
            Channel::Email => self.mailer.is_some(),
            Channel::Sms => self.sms.is_some(),
            Channel::WebPush => self.web_push.is_some(),
            Channel::MobilePush => self.mobile_push.is_some(),
            Channel::InApp => true,
        }
    }

    async fn has_push(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        channel: Channel,
    ) -> Result<bool, Error> {
        // Quyết định kênh đẩy có người nhận hay không: bản vừa commit (thiết bị vừa đăng ký cũng thấy).
        let db = tenant.db();
        let read = db.read_latest();
        match channel {
            Channel::WebPush => {
                read.find::<PushSubscription>()
                    .filter(PushSubscription::USER_ID.eq(user))
                    .exists()
                    .await
            }
            _ => read.find::<DeviceToken>().filter(DeviceToken::USER_ID.eq(user)).exists().await,
        }
    }

    /// Kết quả của thông báo loại `kind` tới người nhận `recipient_key` mang khoá `dedupe_key` đã ghi trước đó, nếu có
    /// (`read_latest`: thấy cả tin vừa ghi bởi lần gọi trước, không giữ write lock).
    pub(crate) async fn existing_outcome(
        &self,
        tenant: &TenantContext,
        kind: &str,
        recipient_key: &str,
        dedupe_key: &str,
    ) -> Result<Option<Outcome>, Error> {
        let rows = tenant
            .db()
            .read_latest()
            .find::<Message>()
            .filter(Message::KIND.eq(kind.to_owned()))
            .filter(Message::DEDUPE_KEY.eq(dedupe_key.to_owned()))
            .filter(Message::RECIPIENT_KEY.eq(recipient_key.to_owned()))
            .all()
            .await?;
        Ok((!rows.is_empty()).then(|| outcome_of(&rows)))
    }

    /// Email gửi tay `manual` (`crate::manual_email`): chỉ kênh `email`. Gọi sau khi đã kiểm permission và đầu vào.
    pub(crate) async fn notify_email(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        notification: Notification,
        manual: &ManualEmail,
    ) -> Result<Outcome, Error> {
        self.notify_one(tenant, kind, notification, Some(manual)).await
    }

    /// Một người nhận. `manual`: email gửi tay có bản sao / đính kèm — chỉ kênh `email`, không gom vào mail tổng hợp
    /// (mail tổng hợp không mang bản sao hay file của từng tin), nội dung dựng ngay (chụp lại, không dựng lại lúc gửi).
    async fn notify_one(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        notification: Notification,
        manual: Option<&ManualEmail>,
    ) -> Result<Outcome, Error> {
        // Đọc trên kết nối ghi (transaction ngắn): thấy cả tin vừa ghi bởi lần gọi trước. Chỉ tin tới CHÍNH người nhận
        // này: địa chỉ sai dạng (không có khoá) thì để `prepare` báo lỗi.
        if let Some(recipient_key) =
            recipient_key(&notification.recipient, self.config.phone_country_code.as_deref())
        {
            let transaction = tenant.db().begin_write().await?;
            let rows =
                messages_of(&transaction, kind.key(), &recipient_key, &notification.dedupe_key)
                    .await?;
            transaction.commit().await?;
            if !rows.is_empty() {
                return Ok(outcome_of(&rows));
            }
        }
        let dedupe_key = notification.dedupe_key.clone();
        let prepared = self.prepare(tenant, kind, notification, manual).await?;
        let recipient_key = prepared.who.recipient_key.clone();
        let transaction = tenant.db().begin_write().await?;
        self.write_prepared(&transaction, tenant, prepared, manual).await?;
        let rows = messages_of(&transaction, kind.key(), &recipient_key, &dedupe_key).await?;
        transaction.commit().await?;
        Ok(outcome_of(&rows))
    }

    /// Phần đọc của một người nhận (NGOÀI transaction ghi): tra người nhận, đồng ý, tuỳ chọn, giới hạn mỗi giờ, lịch
    /// gửi, nội dung chụp của email gửi tay. Ghi bằng [`Self::write_prepared`].
    pub(crate) async fn prepare(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        notification: Notification,
        manual: Option<&ManualEmail>,
    ) -> Result<Prepared, Error> {
        let extras = manual.map(|manual| &manual.extras);
        let who = self.resolve(tenant, &notification.recipient).await?;
        let consented = self.consent_allows(tenant, kind, who.user_id).await?;
        if !consented {
            tracing::info!(
                kind = kind.key(),
                "notification skipped: the recipient's consent does not count"
            );
        }
        let locale = notification
            .locale
            .as_deref()
            .or(who.locale.as_deref())
            .and_then(Language::from_tag)
            .unwrap_or(Language::En)
            .tag();
        // Tin bảo mật không bị tuỳ chọn hay giới hạn giờ chặn.
        let security = kind.category == Category::Security;
        let preferences = match (who.user_id, security) {
            (Some(user), false) => self.preferences_for(tenant, user, kind).await?,
            _ => HashMap::new(),
        };
        let mut plans = Vec::new();
        for channel in
            kind.channels.iter().copied().filter(|c| extras.is_none() || *c == Channel::Email)
        {
            let address = match channel {
                Channel::Email => who.email.clone(),
                Channel::Sms => who.phone.clone(),
                _ => None,
            };
            let reachable = match channel {
                Channel::Email | Channel::Sms => address.is_some(),
                Channel::InApp => who.user_id.is_some(),
                Channel::WebPush | Channel::MobilePush => match who.user_id {
                    Some(user) => self.has_push(tenant, user, channel).await?,
                    None => false,
                },
            };
            let skip = if !consented {
                Some(SkipReason::NoConsent)
            } else if preferences.get(channel.as_str()) == Some(&false) {
                Some(SkipReason::PreferenceOff)
            } else if !reachable {
                Some(SkipReason::NoAddress)
            } else if !self.channel_available(channel) {
                Some(SkipReason::ChannelDisabled)
            } else {
                None
            };
            plans.push(Planned { channel, address, skip, after: None, digest_at: None });
        }
        // Giới hạn mỗi giờ chỉ đếm khi có kênh sẽ gửi; tin bảo mật không bị giới hạn.
        if !security
            && plans.iter().any(|plan| plan.skip.is_none())
            && !self
                .throttle
                .hit(tenant, &throttle_key(&notification.dedupe_key, &who.recipient_key))
                .await?
                .is_allowed()
        {
            for plan in plans.iter_mut().filter(|plan| plan.skip.is_none()) {
                plan.skip = Some(SkipReason::Throttled);
            }
        }
        // Giờ yên lặng và gom tin: chỉ tin giao dịch tới một người dùng.
        let mut schedule = None;
        if let (Some(user), false) = (who.user_id, security) {
            let found = self.schedule_for(tenant, user, who.time_zone.as_deref()).await?;
            let at = now();
            let quiet = found.quiet_until(at);
            let digest = found.next_digest(at);
            for plan in plans.iter_mut().filter(|plan| plan.skip.is_none()) {
                match plan.channel {
                    Channel::Email if extras.is_some() => {}
                    Channel::Email => plan.digest_at = digest,
                    Channel::Sms | Channel::WebPush | Channel::MobilePush => plan.after = quiet,
                    Channel::InApp => {}
                }
            }
            schedule = Some(found);
        }
        let params = if notification.params.is_null() {
            "{}".to_owned()
        } else {
            notification.params.to_string()
        };
        // Email gửi tay: dựng nội dung một lần, NGOÀI transaction (đọc mẫu, thương hiệu), lưu cùng phần thêm.
        let mut snapshot: Option<(String, bool)> = None;
        if let Some(manual) = manual
            && plans.iter().any(|plan| plan.channel == Channel::Email && plan.skip.is_none())
        {
            let (content, fallback) = self
                .manual_content(tenant, kind, locale, &params, notification.link.as_deref())
                .await?;
            let mut extras = manual.extras.clone();
            extras.content = Some(content);
            if let Some(stored) = extras.stored()? {
                snapshot = Some((stored, fallback));
            }
        }
        Ok(Prepared { kind: *kind, notification, who, plans, schedule, params, locale, snapshot })
    }

    /// Phần ghi của một người nhận, trong `transaction` của bên gọi (một người, hay cả một trang người nhận của
    /// lần gửi theo nhóm): dòng tin (trùng khoá thì bỏ qua) và job gửi.
    pub(crate) async fn write_prepared(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        prepared: Prepared,
        manual: Option<&ManualEmail>,
    ) -> Result<(), Error> {
        let Prepared { kind, notification, who, mut plans, schedule, params, locale, snapshot } =
            prepared;
        let kind = &kind;
        // Tin gom: giữ khoá gom của người nhận (job gom giữ cùng khoá khi đọc tin `batched`) rồi tính lượt gom.
        if let (Some(user), Some(schedule)) = (who.user_id, &schedule)
            && plans.iter().any(|plan| plan.digest_at.is_some())
        {
            crate::digest::lock_digest(transaction, user).await?;
            let digest = schedule.next_digest(now());
            for plan in plans.iter_mut().filter(|plan| plan.digest_at.is_some()) {
                plan.digest_at = digest;
            }
        }
        let at = now();
        for plan in &mut plans {
            let id = Uuid::now_v7();
            let inserted = transaction
                .insert(Message {
                    id,
                    tenant_id: TenantKey::new(tenant.id()),
                    kind: kind.key().to_owned(),
                    category: kind.category.as_str().to_owned(),
                    reason: notification.reason.unwrap_or(Reason::Activity).as_str().to_owned(),
                    channel: plan.channel.as_str().to_owned(),
                    user_id: who.user_id,
                    address: plan.address.clone(),
                    locale: locale.to_owned(),
                    params: params.clone(),
                    link: notification.link.clone(),
                    status: match (plan.skip, plan.digest_at) {
                        (Some(_), _) => "skipped",
                        (None, Some(_)) => "batched",
                        (None, None) => "queued",
                    }
                    .to_owned(),
                    skip_reason: plan.skip.map_or("", SkipReason::as_str).to_owned(),
                    attempts: 0,
                    provider_reference: None,
                    // Mẫu của khách không dựng được lúc chụp nội dung: đã dùng mẫu mặc định.
                    error_code: match (&snapshot, plan.skip) {
                        (Some((_, true)), None) => Some("template_fallback".to_owned()),
                        _ => None,
                    },
                    dedupe_key: notification.dedupe_key.clone(),
                    recipient_key: who.recipient_key.clone(),
                    created_at: at,
                    sent_at: None,
                    deliver_after: plan.after,
                    // Tin bị bỏ qua không bao giờ gửi: không giữ bcc / bản chụp quyền của nó.
                    mail_extras: match (&snapshot, plan.skip) {
                        (Some((stored, _)), None) => Some(stored.clone()),
                        _ => None,
                    },
                })
                .on_conflict_do_nothing([
                    Message::TENANT_ID.key(),
                    Message::KIND.key(),
                    Message::DEDUPE_KEY.key(),
                    Message::RECIPIENT_KEY.key(),
                    Message::CHANNEL.key(),
                ])
                .exec()
                .await?;
            // Email gửi tay: ghi event audit cùng transaction (người gọi, loại, SỐ người nhận, ID file — không địa chỉ).
            if let Some(manual) = manual
                && inserted > 0
            {
                manual.record(&self.outbox, transaction, tenant, kind, id, plan.skip).await?;
            }
            if inserted == 0 || plan.skip.is_some() {
                continue;
            }
            match (plan.digest_at, who.user_id) {
                // Mỗi email gom một job riêng, không dùng chung với tin khác: job chạy (tới hạn hay chạy lại tay) lúc
                // nào cũng gửi mọi tin đang gom, nên không tin nào nằm `batched` mà không còn job sẽ chạy.
                (Some(digest_at), Some(user)) => {
                    self.jobs
                        .enqueue(
                            transaction,
                            tenant,
                            &SendDigest { user_id: user, message_id: id },
                            EnqueueOptions::default()
                                .unique_key(format!("digest:{id}"))
                                .run_at(digest_at),
                        )
                        .await?;
                }
                _ => {
                    self.jobs
                        .enqueue(
                            transaction,
                            tenant,
                            &Deliver { message_id: id },
                            deliver_options(id, plan.after),
                        )
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// Tham số của mẫu từ JSON đã lưu: chữ giữ nguyên, số và đúng / sai thành chữ.
    pub(crate) fn params_of(raw: &str) -> Vec<(String, String)> {
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
            return Vec::new();
        };
        map.into_iter()
            .filter_map(|(name, value)| match value {
                Value::String(text) => Some((name, text)),
                Value::Number(number) => Some((name, number.to_string())),
                Value::Bool(flag) => Some((name, flag.to_string())),
                _ => None,
            })
            .collect()
    }
}
