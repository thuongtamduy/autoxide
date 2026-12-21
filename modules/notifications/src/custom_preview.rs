//! Xem trước và gửi thử mẫu thông báo của khách: đọc nội dung một bản (nháp, đang dùng, phiên bản), dựng với dữ liệu
//! mẫu và gửi thử tới chính người gọi. Tách khỏi `custom` (soạn, xuất bản, phiên bản) theo trách nhiệm.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::mail::Mail;
use serde_json::Value;
use uuid::Uuid;

use crate::api::{Channel, NotificationKind, Reason};
use crate::custom::{
    Content, Preview, Source, draft_key, draft_not_found, not_published, require_read, sample_of,
    schema_has_root, schema_of, version_key, version_not_found,
};
use crate::entity::{Inbox, TemplateDraft, TemplateVersion};
use crate::permissions::TEMPLATES_MANAGE;
use crate::service::NotificationsService;

pub(crate) fn test_send_unsupported() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.test_send_unsupported",
        "A test can only be sent on the `email` channel (to your verified email) or the `in_app` \
         channel (to your inbox).",
    )
}

pub(crate) fn test_address_unverified() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.test_address_unverified",
        "Your email is not verified; a test email only goes to your own verified address.",
    )
}

pub(crate) fn test_send_throttled() -> Error {
    Error::too_many_requests(
        "notifications.test_send_throttled",
        "Too many test sends in the last hour; try again later.",
    )
}

impl NotificationsService {
    /// Nội dung của bản `source`.
    async fn content_of(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        channel: Channel,
        locale: &str,
        source: Source,
    ) -> Result<Content, Error> {
        let db = tenant.db();
        // Test-send gửi thư thật từ bản này: đọc bản vừa commit (bản sao đọc có thể chưa có bản nháp vừa lưu).
        let read = db.read_latest();
        match source {
            Source::Draft => read
                .find::<TemplateDraft>()
                .filter(draft_key(kind.key(), channel.as_str(), locale))
                .one()
                .await?
                .as_ref()
                .map(Content::from)
                .ok_or_else(draft_not_found),
            Source::Published => self
                .live_content(tenant, kind.key(), channel.as_str(), locale)
                .await?
                .ok_or_else(not_published),
            Source::Version(version) => read
                .find::<TemplateVersion>()
                .filter(version_key(kind.key(), channel.as_str(), locale))
                .filter(TemplateVersion::VERSION.eq(version))
                .one()
                .await?
                .as_ref()
                .map(Content::from)
                .ok_or_else(version_not_found),
        }
    }

    /// Xem trước bản `source` với dữ liệu mẫu của loại, hay `data` của người gọi (chỉ khoá có
    /// trong schema).
    pub(crate) async fn preview_template(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
        source: Source,
        data: Option<Value>,
    ) -> Result<Preview, Error> {
        require_read(principal)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        let schema = schema_of(&kind);
        let context = match data {
            None | Some(Value::Null) => sample_of(&kind),
            Some(Value::Object(map)) => {
                let unknown: Vec<FieldError> = map
                    .keys()
                    .filter(|key| !schema_has_root(&schema, key))
                    .map(|key| {
                        FieldError::new(
                            format!("data.{key}"),
                            "template.unknown_variable",
                            "is not a variable of this kind of template",
                        )
                    })
                    .collect();
                if !unknown.is_empty() {
                    return Err(Error::validation(unknown));
                }
                Value::Object(map)
            }
            Some(_) => {
                return Err(Error::validation(vec![FieldError::new(
                    "data",
                    "invalid",
                    "must be an object",
                )]));
            }
        };
        let content = self.content_of(tenant, &kind, channel, locale, source).await?;
        self.render_content(tenant, channel, locale, &content, &context).await
    }

    /// Gửi thử bản `source` (dữ liệu mẫu) tới CHÍNH người gọi: email đã xác minh của họ, hay hộp
    /// thư của họ. Không nhận địa chỉ tuỳ ý — không dùng làm công cụ gửi thư rác; có throttle.
    pub(crate) async fn test_send_template(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
        source: Source,
    ) -> Result<Channel, Error> {
        principal.require(&TEMPLATES_MANAGE)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        if !matches!(channel, Channel::Email | Channel::InApp) {
            return Err(test_send_unsupported());
        }
        let content = self.content_of(tenant, &kind, channel, locale, source).await?;
        let user = principal.user_id();
        let email = match channel {
            Channel::Email => {
                let mailer = self.mailer.clone().ok_or_else(test_send_unsupported)?;
                let users = self.users.clone().ok_or_else(test_address_unverified)?;
                let found = users.find(tenant, user).await?.ok_or_else(test_address_unverified)?;
                if found.email_verified_at.is_none() || !found.is_active() {
                    return Err(test_address_unverified());
                }
                Some((mailer, found.email))
            }
            _ => None,
        };
        if !self.test_throttle.hit(tenant, &format!("test:{user}")).await?.is_allowed() {
            return Err(test_send_throttled());
        }
        let rendered =
            self.render_content(tenant, channel, locale, &content, &sample_of(&kind)).await?;
        let subject = format!("[Test] {}", rendered.subject);
        match email {
            Some((mailer, address)) => {
                // Địa chỉ là email đã xác minh của chính người gọi: thư thuộc tài khoản của họ.
                let mut mail = Mail::new(address, subject, rendered.text).to_user(user);
                if let Some(html) = rendered.html {
                    mail = mail.html(html);
                }
                mailer.send(tenant, mail).await?;
            }
            None => {
                let item = Inbox {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id: user,
                    kind: kind.key().to_owned(),
                    category: kind.category.as_str().to_owned(),
                    reason: Reason::Manual.as_str().to_owned(),
                    title: subject.chars().take(300).collect(),
                    body: rendered.text,
                    link: None,
                    read_at: None,
                    done: false,
                    done_at: None,
                    saved: false,
                    created_at: Timestamp::now(),
                };
                let transaction = tenant.db().begin_write().await?;
                transaction.insert(item.clone()).exec().await?;
                self.record_received(&transaction, tenant, &item).await?;
                transaction.commit().await?;
            }
        }
        tracing::info!(
            kind = kind.key(),
            channel = channel.as_str(),
            "notification template test sent"
        );
        Ok(channel)
    }
}
