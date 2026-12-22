//! Phần của chính người dùng: tuỳ chọn nhận, đăng ký web push, token thiết bị (hộp thư ở `inbox`).
//! Chỉ cần đăng nhập; mỗi người chỉ thấy và sửa phần của mình.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{Category, Channel};
use crate::delivery::{DEVICE_TOKEN_PURPOSE, PUSH_AUTH_PURPOSE};
use crate::entity::{DeviceToken, Preference, PushSubscription};
use crate::events;
use crate::service::NotificationsService;

pub(crate) fn preference_locked() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.preference_locked",
        "Security notifications cannot be turned off.",
    )
}

pub(crate) fn push_subscription_invalid() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.push_subscription_invalid",
        "The push subscription is not valid: send the `endpoint` (https, on a push service this server allows) and \
         the `p256dh` and `auth` keys of the browser's PushSubscription.",
    )
}

/// Endpoint web push dùng được: `https`, không userinfo (`user:pass@`), host là tên miền (không IP) trùng một mục của
/// `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` hay là host con của nó (sau dấu chấm), cổng mặc định. Trả URL đã chuẩn hoá
/// (`url`), là thứ được lưu và được gọi: kiểm một chuỗi mà lưu / gửi chuỗi khác thì bộ phân tích khác (của thư viện HTTP)
/// có thể ra host khác (`https://fcm.googleapis.com\@evil.example/x`). Dùng chung lúc đăng ký và lúc gửi.
///
/// Endpoint do người dùng gửi, bộ gửi sẽ gọi tới nó: chỉ "URL công khai" thì máy chủ thành công cụ gọi URL bất kỳ thay
/// người dùng.
pub(crate) fn allowed_push_endpoint(endpoint: &str, hosts: &[String]) -> Option<String> {
    let url = url::Url::parse(endpoint.trim()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let Some(url::Host::Domain(host)) = url.host() else { return None };
    let host = host.to_ascii_lowercase();
    // Nhãn rỗng (`.fcm…`, `a..fcm…`, dấu chấm cuối): không phải host con thật, DNS không phân giải.
    if host.split('.').any(str::is_empty) {
        return None;
    }
    let allowed = hosts.iter().any(|allowed| {
        host == *allowed
            || host.strip_suffix(allowed.as_str()).is_some_and(|rest| rest.ends_with('.'))
    });
    allowed.then(|| url.as_str().to_owned())
}

pub(crate) fn push_subscription_not_found() -> Error {
    Error::not_found(
        "notifications.push_subscription_not_found",
        "There is no such push subscription of yours.",
    )
}

pub(crate) fn device_token_not_found() -> Error {
    Error::not_found("notifications.device_token_not_found", "There is no such device of yours.")
}

/// Một thay đổi tuỳ chọn: `target` là `kind:<khoá>` hay `category:<nhóm>`.
#[derive(Debug, Clone)]
pub(crate) struct PreferenceChange {
    pub target: String,
    pub channel: String,
    pub enabled: bool,
}

/// Một đăng ký web push gửi lên.
#[derive(Debug, Clone)]
pub(crate) struct NewPushSubscription {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub user_agent: Option<String>,
}

/// Một token thiết bị gửi lên.
#[derive(Debug, Clone)]
pub(crate) struct NewDeviceToken {
    pub platform: String,
    pub token: String,
    pub app_id: String,
    pub locale: Option<String>,
}

/// Chuỗi base64url (không đệm) dài `min..=max` ký tự.
fn base64url(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl NotificationsService {
    // ---- Tuỳ chọn nhận ---------------------------------------------------------------------------

    pub(crate) async fn my_preferences(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Vec<Preference>, Error> {
        tenant
            .db()
            .read()
            .find::<Preference>()
            .filter(Preference::USER_ID.eq(principal.user_id()))
            .all()
            .await
    }

    /// Đổi tuỳ chọn nhận; trả số lựa chọn đã lưu. Mọi lỗi của đầu vào báo một lần. Tắt thông báo bảo mật →
    /// `notifications.preference_locked`.
    pub(crate) async fn set_preferences(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        changes: Vec<PreferenceChange>,
    ) -> Result<usize, Error> {
        let mut problems = Vec::new();
        let mut locked = false;
        if changes.is_empty() || changes.len() > 200 {
            problems.push(FieldError::new("items", "length", "must have 1 to 200 items"));
        }
        for (index, change) in changes.iter().enumerate() {
            let category = if let Some(key) = change.target.strip_prefix("kind:") {
                self.kinds.get(key).map(|kind| kind.category)
            } else {
                change.target.strip_prefix("category:").and_then(Category::parse)
            };
            match category {
                None => problems.push(FieldError::new(
                    format!("items[{index}].target"),
                    "invalid",
                    "must be `kind:<a declared kind>` or `category:<security|transactional>`",
                )),
                Some(Category::Security) if !change.enabled => locked = true,
                Some(_) => {}
            }
            if Channel::parse(&change.channel).is_none() {
                problems.push(FieldError::new(
                    format!("items[{index}].channel"),
                    "invalid",
                    "must be `email`, `sms`, `web_push`, `in_app` or `mobile_push`",
                ));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if locked {
            return Err(preference_locked());
        }
        if changes.iter().any(|change| change.enabled) {
            self.directory.ensure_writable(tenant).await?;
        }
        self.store_preferences(tenant, principal.user_id(), Actor::from(principal), &changes)
            .await?;
        // Trả số lựa chọn đã lưu, không đọc lại danh sách: bản đọc có thể trễ, và danh sách đầy đủ có trang riêng
        // (`GET /me/preferences`).
        Ok(changes.len())
    }

    /// Lưu tuỳ chọn đã kiểm của `user` cùng event `preferences_updated`, một transaction. Dùng chung cho
    /// `PUT /me/preferences` và link huỷ nhận một chạm trong email (`crate::unsubscribe`).
    pub(crate) async fn store_preferences(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        actor: Actor,
        changes: &[PreferenceChange],
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let at = Timestamp::now();
        for change in changes {
            transaction
                .insert(Preference {
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id: user,
                    target: change.target.clone(),
                    channel: change.channel.clone(),
                    enabled: change.enabled,
                    updated_at: at,
                })
                .on_conflict_update(
                    [
                        Preference::TENANT_ID.key(),
                        Preference::USER_ID.key(),
                        Preference::TARGET.key(),
                        Preference::CHANNEL.key(),
                    ],
                    [Preference::ENABLED.updated(), Preference::UPDATED_AT.updated()],
                )
                .exec()
                .await?;
        }
        let event = events::PreferencesUpdated { user_id: user, changes: changes.len() };
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                Some(format!("notifications.preferences:{user}")),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    // ---- Web push --------------------------------------------------------------------------------

    pub(crate) async fn add_push_subscription(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewPushSubscription,
    ) -> Result<PushSubscription, Error> {
        // Địa chỉ do trình duyệt (tức người dùng) gửi; bộ gửi sẽ gọi tới nó: chỉ nhận máy chủ công khai
        // — không `localhost`, IP nội bộ, link-local (metadata của cloud). Lưu bản đã chuẩn hoá.
        let raw = input.endpoint.trim();
        let endpoint = allowed_push_endpoint(raw, &self.config.push_hosts).unwrap_or_default();
        let valid = !endpoint.is_empty()
            && !raw.chars().any(char::is_control)
            && autoxide_kernel::unstable::net::check_target_url(&endpoint, &["https"], false)
                .is_ok()
            && endpoint.len() <= 2000
            && !endpoint.chars().any(char::is_control)
            && base64url(&input.p256dh, 80, 100)
            && base64url(&input.auth, 16, 32);
        if !valid {
            return Err(push_subscription_invalid());
        }
        let secret =
            self.secret.as_ref().ok_or_else(autoxide_kernel::unstable::push::web_push_disabled)?;
        let sealer = secret.sealer().await?;
        let key = autoxide_kernel::secret::sha256(&endpoint);
        let user_agent = input.user_agent.map(|agent| agent.chars().take(300).collect::<String>());
        let transaction = tenant.db().begin_write().await?;
        // Trần mỗi người: khoá trước khi thêm (`crate::devices`).
        self.lock_push_subscriptions(&transaction, principal.user_id()).await?;
        let existing = transaction
            .find::<PushSubscription>()
            .filter(PushSubscription::ENDPOINT_KEY.eq(key.clone()))
            .one()
            .await?;
        let candidate = existing.as_ref().map_or_else(Uuid::now_v7, |row| row.id);
        let sealed = sealer.seal(
            tenant.id(),
            PUSH_AUTH_PURPOSE,
            &candidate.to_string(),
            input.auth.as_bytes(),
        )?;
        let at = Timestamp::now();
        // Cùng trình duyệt đăng ký lại (có thể bởi người khác trên cùng máy): cập nhật dòng cũ.
        transaction
            .insert(PushSubscription {
                id: candidate,
                tenant_id: TenantKey::new(tenant.id()),
                user_id: principal.user_id(),
                endpoint,
                endpoint_key: key.clone(),
                p256dh: input.p256dh,
                auth_secret: sealed,
                user_agent,
                failures: 0,
                created_at: at,
                last_used_at: None,
            })
            .on_conflict_update(
                [PushSubscription::TENANT_ID.key(), PushSubscription::ENDPOINT_KEY.key()],
                [
                    PushSubscription::USER_ID.updated(),
                    PushSubscription::P256DH.updated(),
                    PushSubscription::AUTH_SECRET.updated(),
                    PushSubscription::USER_AGENT.updated(),
                    PushSubscription::FAILURES.updated(),
                ],
            )
            .exec()
            .await?;
        // Dòng thật của endpoint này. Hai lần đăng ký cùng trình duyệt chạy cùng lúc đều
        // thấy "chưa có", mỗi bên sinh một ID; trên Postgres bên sau rơi vào nhánh cập nhật của dòng
        // bên trước — dòng giữ ID bên trước nhưng bản mã gắn ID bên sau, gửi push hỏng mãi. Bản mã
        // gắn ID nên niêm lại theo ID của dòng.
        let row = transaction
            .find::<PushSubscription>()
            .filter(PushSubscription::ENDPOINT_KEY.eq(key.clone()))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| Error::internal("a push subscription vanished"))?;
        let id = row.id;
        if id != candidate {
            let sealed = sealer.seal(
                tenant.id(),
                PUSH_AUTH_PURPOSE,
                &id.to_string(),
                input.auth.as_bytes(),
            )?;
            transaction
                .update::<PushSubscription>()
                .set(PushSubscription::AUTH_SECRET, sealed)
                .filter(PushSubscription::ID.eq(id))
                .exec()
                .await?;
        }
        // Trần mỗi người (`crate::devices`): đăng ký mới đẩy ra cái lâu không dùng nhất.
        self.trim_push_subscriptions(
            &transaction,
            tenant,
            Actor::from(principal),
            principal.user_id(),
            id,
        )
        .await?;
        let event = events::PushSubscriptionAdded {
            id,
            user_id: principal.user_id(),
            channel: Channel::WebPush.as_str().to_owned(),
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("notifications.push_subscription:{id}")),
                &event,
            )
            .await?;
        let saved = transaction
            .find::<PushSubscription>()
            .filter(PushSubscription::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a push subscription vanished"))?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Xoá đăng ký `id` của `user` (người dùng gỡ, hay dịch vụ đẩy báo đã mất). Không có: `false`.
    pub(crate) async fn remove_push_subscription(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        user: Uuid,
        reason: &str,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<PushSubscription>()
            .filter(PushSubscription::ID.eq(id))
            .filter(PushSubscription::USER_ID.eq(user))
            .exec()
            .await?;
        if deleted > 0 {
            let event = events::PushSubscriptionRemoved {
                id,
                user_id: user,
                channel: Channel::WebPush.as_str().to_owned(),
                reason: reason.to_owned(),
            };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    Some(format!("notifications.push_subscription:{id}")),
                    &event,
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(deleted > 0)
    }

    // ---- Thiết bị di động ------------------------------------------------------------------------

    pub(crate) async fn add_device_token(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewDeviceToken,
    ) -> Result<DeviceToken, Error> {
        let mut problems = Vec::new();
        if !["ios", "android"].contains(&input.platform.as_str()) {
            problems.push(FieldError::new("platform", "invalid", "must be `ios` or `android`"));
        }
        if input.token.is_empty()
            || input.token.len() > 4096
            || input.token.chars().any(char::is_control)
        {
            problems.push(FieldError::new("token", "length", "must be 1 to 4096 characters"));
        }
        if input.app_id.is_empty() || input.app_id.len() > 200 {
            problems.push(FieldError::new("app_id", "length", "must be 1 to 200 characters"));
        }
        let locale = match input.locale.as_deref() {
            None => None,
            Some(raw) => match autoxide_kernel::i18n::Language::from_tag(raw) {
                Some(language) => Some(language.tag().to_owned()),
                None => {
                    problems.push(FieldError::new("locale", "invalid", "must be `en` or `vi`"));
                    None
                }
            },
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let secret = self
            .secret
            .as_ref()
            .ok_or_else(autoxide_kernel::unstable::push::mobile_push_disabled)?;
        let sealer = secret.sealer().await?;
        let key = autoxide_kernel::secret::sha256(&input.token);
        let transaction = tenant.db().begin_write().await?;
        self.lock_device_tokens(&transaction, principal.user_id()).await?;
        let existing = transaction
            .find::<DeviceToken>()
            .filter(DeviceToken::TOKEN_KEY.eq(key.clone()))
            .one()
            .await?;
        let candidate = existing.as_ref().map_or_else(Uuid::now_v7, |row| row.id);
        let sealed = sealer.seal(
            tenant.id(),
            DEVICE_TOKEN_PURPOSE,
            &candidate.to_string(),
            input.token.as_bytes(),
        )?;
        transaction
            .insert(DeviceToken {
                id: candidate,
                tenant_id: TenantKey::new(tenant.id()),
                user_id: principal.user_id(),
                platform: input.platform,
                token: sealed,
                token_key: key.clone(),
                app_id: input.app_id,
                locale,
                failures: 0,
                created_at: Timestamp::now(),
                last_used_at: None,
            })
            .on_conflict_update(
                [DeviceToken::TENANT_ID.key(), DeviceToken::TOKEN_KEY.key()],
                [
                    DeviceToken::USER_ID.updated(),
                    DeviceToken::PLATFORM.updated(),
                    DeviceToken::TOKEN.updated(),
                    DeviceToken::APP_ID.updated(),
                    DeviceToken::LOCALE.updated(),
                    DeviceToken::FAILURES.updated(),
                ],
            )
            .exec()
            .await?;
        // Dòng thật của token này: như đăng ký web push ở trên, hai lần đăng ký cùng lúc thì bản
        // mã phải gắn ID của dòng, không phải ID bên này đã sinh.
        let row = transaction
            .find::<DeviceToken>()
            .filter(DeviceToken::TOKEN_KEY.eq(key.clone()))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| Error::internal("a device token vanished"))?;
        let id = row.id;
        if id != candidate {
            let sealed = sealer.seal(
                tenant.id(),
                DEVICE_TOKEN_PURPOSE,
                &id.to_string(),
                input.token.as_bytes(),
            )?;
            transaction
                .update::<DeviceToken>()
                .set(DeviceToken::TOKEN, sealed)
                .filter(DeviceToken::ID.eq(id))
                .exec()
                .await?;
        }
        self.trim_device_tokens(
            &transaction,
            tenant,
            Actor::from(principal),
            principal.user_id(),
            id,
        )
        .await?;
        let event = events::PushSubscriptionAdded {
            id,
            user_id: principal.user_id(),
            channel: Channel::MobilePush.as_str().to_owned(),
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("notifications.device_token:{id}")),
                &event,
            )
            .await?;
        let saved = transaction
            .find::<DeviceToken>()
            .filter(DeviceToken::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a device token vanished"))?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Thiết bị di động người gọi đã đăng ký, mới nhất trước (không trả token).
    pub(crate) async fn my_device_tokens(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<DeviceToken>, Error> {
        // Một trang theo id (mới trước mặc định), keyset trong database (index
        // `notifications_device_tokens_user_page_idx`).
        tenant
            .db()
            .read()
            .find::<DeviceToken>()
            .filter(DeviceToken::USER_ID.eq(principal.user_id()))
            .page(DeviceToken::ID, page)
            .await
    }

    pub(crate) async fn remove_device_token(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        user: Uuid,
        reason: &str,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<DeviceToken>()
            .filter(DeviceToken::ID.eq(id))
            .filter(DeviceToken::USER_ID.eq(user))
            .exec()
            .await?;
        if deleted > 0 {
            let event = events::PushSubscriptionRemoved {
                id,
                user_id: user,
                channel: Channel::MobilePush.as_str().to_owned(),
                reason: reason.to_owned(),
            };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    Some(format!("notifications.device_token:{id}")),
                    &event,
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(deleted > 0)
    }
}

#[cfg(test)]
mod push_endpoint_tests {
    use super::allowed_push_endpoint;

    fn hosts() -> Vec<String> {
        ["fcm.googleapis.com", "push.apple.com"].map(str::to_owned).to_vec()
    }

    #[test]
    fn nhan_dich_vu_va_host_con_tra_ban_chuan_hoa() {
        let hosts = hosts();
        assert_eq!(
            allowed_push_endpoint(" https://FCM.googleapis.com/fcm/send/a ", &hosts).as_deref(),
            Some("https://fcm.googleapis.com/fcm/send/a")
        );
        assert!(allowed_push_endpoint("https://web.push.apple.com/x", &hosts).is_some());
        assert!(allowed_push_endpoint("https://fcm.googleapis.com:443/x", &hosts).is_some());
        // `\` thành `/`: host là dịch vụ đẩy, phần `@evil` chỉ còn trong path.
        assert_eq!(
            allowed_push_endpoint("https://fcm.googleapis.com\\@evil.example/x", &hosts).as_deref(),
            Some("https://fcm.googleapis.com/@evil.example/x")
        );
    }

    #[test]
    fn tu_choi_endpoint_khong_an_toan() {
        let hosts = hosts();
        for endpoint in [
            "http://fcm.googleapis.com/x",
            "https://user@fcm.googleapis.com/x",
            "https://user:pass@fcm.googleapis.com/x",
            "https://fcm.googleapis.com@evil.example/x",
            "https://fcm.googleapis.com./x",
            "https://142.250.0.1/x",
            "https://[2001:db8::1]/x",
            "https://evilfcm.googleapis.com/x",
            "https://xpush.apple.com/x",
            "https://fcm.googleapis.com.evil.example/x",
            "https://fcm.googleapis.com:8443/x",
            "https://.fcm.googleapis.com/x",
            "https://a..fcm.googleapis.com/x",
            "not a url",
        ] {
            assert_eq!(allowed_push_endpoint(endpoint, &hosts), None, "{endpoint}");
        }
    }
}
