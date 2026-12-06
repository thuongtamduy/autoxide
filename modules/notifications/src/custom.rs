//! Mẫu thông báo khách tự soạn: cú pháp của bộ dựng mẫu kernel (`{{ code }}`, `{% if %}`,
//! `{% for %}`), kiểm biến theo schema của loại khi lưu, bản nháp → xuất bản (bản đã xuất bản không
//! đổi, giữ 20 bản gần nhất) → quay lại bản cũ, xem trước bằng dữ liệu mẫu, gửi thử tới chính người
//! gọi. Không có mẫu đang dùng thì tin dùng mẫu mặc định theo i18n.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::Mail;
use autoxide_kernel::unstable::template::{Output, TemplateSchema, Variable};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::api::{Category, Channel, NotificationKind, Reason};
use crate::delivery::UNSUBSCRIBE_FOOTER;
use crate::entity::{Inbox, Message, TemplateDraft, TemplateLive, TemplateVersion};
use crate::events;
use crate::layout::{escape, mail_html, text_to_html};
use crate::permissions::{TEMPLATES_MANAGE, TEMPLATES_READ};
use crate::service::{NotificationsService, now};

/// Số bản đã xuất bản giữ lại cho mỗi (loại, kênh, ngôn ngữ).
const KEEP_VERSIONS: i32 = 20;

/// Mô tả biến suy ra từ chỗ điền `{tên}` của mẫu mặc định.
const DERIVED: &str = "A value the module sends with this kind of notification.";
const LINK: &str = "Page opened from the notification (may be empty).";

pub(crate) fn draft_not_found() -> Error {
    Error::not_found(
        "notifications.template_draft_not_found",
        "There is no draft for this template; save one with `PUT …/draft` first.",
    )
}

pub(crate) fn version_not_found() -> Error {
    Error::not_found(
        "notifications.template_version_not_found",
        "There is no such published version of this template (only the last 20 are kept).",
    )
}

pub(crate) fn not_published() -> Error {
    Error::not_found(
        "notifications.template_not_published",
        "This template has no published version in use; the default text applies.",
    )
}

pub(crate) fn template_locked() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.template_locked",
        "This message always uses its default text and cannot be replaced with a custom template: the opt-out \
         confirmation is fixed by law, and a security message carries a secret code or link.",
    )
}

/// Loại tin khách không thay mẫu được: tin xác nhận từ chối quảng cáo (nội dung do pháp luật định, mẫu khách có thể
/// chèn quảng cáo) và tin bảo mật (mã xác minh, cảnh báo đăng nhập — mẫu tự soạn đặt được `{{ code }}` / `{{ link }}`
/// vào ảnh ngoài hay link tới máy chủ lạ, lộ mã khi thư được mở hay link được bấm).
pub(crate) fn locked(kind: &NotificationKind) -> bool {
    kind.template.key == crate::registry::OPT_OUT_CONFIRMED.template.key
        || kind.category == Category::Security
}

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

/// Nội dung một mẫu (bản nháp hay bản đã xuất bản).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Content {
    /// Tiêu đề: chủ đề email, tiêu đề đẩy và hộp thư.
    pub subject: String,
    /// Bản chữ thuần: email (phần chữ), hộp thư.
    pub body_text: String,
    /// Bản HTML của email (đặt trong khung MJML); `None` → sinh từ `body_text`.
    pub body_html: Option<String>,
    /// SMS, ZNS, đẩy.
    pub short: String,
    pub zns_template_id: Option<String>,
}

impl From<&TemplateDraft> for Content {
    fn from(row: &TemplateDraft) -> Self {
        Content {
            subject: row.subject.clone(),
            body_text: row.body_text.clone(),
            body_html: row.body_html.clone(),
            short: row.short.clone(),
            zns_template_id: row.zns_template_id.clone(),
        }
    }
}

impl From<&TemplateVersion> for Content {
    fn from(row: &TemplateVersion) -> Self {
        Content {
            subject: row.subject.clone(),
            body_text: row.body_text.clone(),
            body_html: row.body_html.clone(),
            short: row.short.clone(),
            zns_template_id: row.zns_template_id.clone(),
        }
    }
}

/// Bản nào để xem trước / gửi thử.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Draft,
    Published,
    Version(i32),
}

/// Kết quả dựng (xem trước).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Preview {
    pub subject: String,
    pub text: String,
    /// Mail HTML hoàn chỉnh (khung MJML) — chỉ kênh `email`.
    pub html: Option<String>,
    pub short: String,
}

/// Danh sách bản đã xuất bản và bản đang dùng.
pub(crate) struct Versions {
    pub items: autoxide_kernel::pagination::Page<TemplateVersion>,
    pub live: Option<i32>,
}

/// Tên các chỗ điền `{tên}` (giữ thời gian sống của chuỗi gốc: mẫu mặc định là `&'static str`).
fn placeholders(template: &str) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        match after.split_once('}') {
            Some((name, _))
                if !name.is_empty()
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
            {
                if !names.contains(&name) {
                    names.push(name);
                }
                rest = &after[name.len() + 1..];
            }
            _ => rest = after,
        }
    }
    names
}

/// Schema biến của loại: khai sẵn, hay suy ra từ mẫu mặc định (cộng `link`).
pub(crate) fn schema_of(kind: &NotificationKind) -> TemplateSchema {
    if !kind.variables.is_empty() {
        return TemplateSchema::new(kind.variables.to_vec());
    }
    let template = kind.template;
    let mut variables: Vec<Variable> = Vec::new();
    for text in [template.title, template.body, template.short] {
        for name in placeholders(text) {
            if !variables.iter().any(|known| known.path == name) {
                variables.push(Variable::optional(name, DERIVED));
            }
        }
    }
    if !variables.iter().any(|known| known.path == "link") {
        variables.push(Variable::optional("link", LINK));
    }
    TemplateSchema::new(variables)
}

/// Dữ liệu mẫu của loại: khai sẵn, hay `"[tên]"` cho mỗi biến (đường dẫn chấm thành object lồng).
pub(crate) fn sample_of(kind: &NotificationKind) -> Value {
    if let Some(Value::Object(map)) = kind.sample.and_then(|raw| serde_json::from_str(raw).ok()) {
        return Value::Object(map);
    }
    let mut root = Map::new();
    for variable in schema_of(kind).variables {
        let parts: Vec<&str> = variable.path.split('.').collect();
        let mut node = &mut root;
        for (index, part) in parts.iter().enumerate() {
            if index + 1 == parts.len() {
                let value = if *part == "link" {
                    json!("https://www.example.com/")
                } else {
                    json!(format!("[{part}]"))
                };
                node.entry((*part).to_owned()).or_insert(value);
            } else {
                let next = node.entry((*part).to_owned()).or_insert_with(|| json!({}));
                if !next.is_object() {
                    *next = json!({});
                }
                let Value::Object(child) = next else { break };
                node = child;
            }
        }
    }
    Value::Object(root)
}

/// Khoá gốc `key` có thuộc schema không (là một biến, hay gốc của một biến đã khai).
fn schema_has_root(schema: &TemplateSchema, key: &str) -> bool {
    schema.variables.iter().any(|variable| {
        variable.path == key
            || variable.path.strip_prefix(key).is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Ngữ cảnh dựng lúc gửi: tham số của tin cộng `link`.
pub(crate) fn send_context(params: &str, link: Option<&str>) -> Value {
    let mut map = match serde_json::from_str::<Value>(params) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    map.insert("link".to_owned(), link.map_or(Value::String(String::new()), |link| json!(link)));
    Value::Object(map)
}

// Một mẫu là (loại, kênh, ngôn ngữ) trong khách; khách do handle `tenant.db()` lọc. Ba bảng mẫu cùng ba cột đó.
fn draft_key(kind: &str, channel: &str, locale: &str) -> Cond<TemplateDraft> {
    Cond::all()
        .with(TemplateDraft::KIND.eq(kind.to_owned()))
        .with(TemplateDraft::CHANNEL.eq(channel.to_owned()))
        .with(TemplateDraft::LOCALE.eq(locale.to_owned()))
}

fn live_key(kind: &str, channel: &str, locale: &str) -> Cond<TemplateLive> {
    Cond::all()
        .with(TemplateLive::KIND.eq(kind.to_owned()))
        .with(TemplateLive::CHANNEL.eq(channel.to_owned()))
        .with(TemplateLive::LOCALE.eq(locale.to_owned()))
}

fn version_key(kind: &str, channel: &str, locale: &str) -> Cond<TemplateVersion> {
    Cond::all()
        .with(TemplateVersion::KIND.eq(kind.to_owned()))
        .with(TemplateVersion::CHANNEL.eq(channel.to_owned()))
        .with(TemplateVersion::LOCALE.eq(locale.to_owned()))
}

impl NotificationsService {
    /// Kiểm nội dung: độ dài, trường bắt buộc theo kênh, cú pháp và biến theo schema — gom mọi lỗi
    /// báo một lần.
    fn check_content(
        &self,
        kind: &NotificationKind,
        channel: Channel,
        content: &Content,
    ) -> Result<(), Error> {
        // Tin luôn dùng mẫu mặc định (xem `locked`): chặn ngay lúc lưu / xuất bản.
        if locked(kind) {
            return Err(template_locked());
        }
        let mut problems = Vec::new();
        // Trường bắt buộc theo kênh: email và hộp thư cần tiêu đề + chữ; SMS / ZNS cần tin ngắn;
        // đẩy cần tiêu đề + tin ngắn.
        let (needs_subject, needs_text, needs_short) = match channel {
            Channel::Email | Channel::InApp => (true, true, false),
            Channel::Sms | Channel::Zns => (false, false, true),
            Channel::WebPush | Channel::MobilePush => (true, false, true),
        };
        let html = content.body_html.as_deref().unwrap_or_default();
        for (field, value, max, needed) in [
            ("subject", content.subject.as_str(), 300, needs_subject),
            ("body_text", content.body_text.as_str(), 20_000, needs_text),
            ("body_html", html, 60_000, false),
            ("short", content.short.as_str(), 500, needs_short),
        ] {
            let count = value.chars().count();
            if (needed && value.trim().is_empty()) || count > max {
                problems.push(
                    FieldError::new(field, "length", "must be 1 to {max} characters")
                        .with_param("max", max),
                );
            }
        }
        if content.body_html.is_some() && channel != Channel::Email {
            problems.push(FieldError::new(
                "body_html",
                "invalid",
                "is only used on the `email` channel",
            ));
        }
        if let Some(id) = &content.zns_template_id
            && (id.is_empty() || id.len() > 64)
        {
            problems.push(FieldError::new(
                "zns_template_id",
                "length",
                "must be 1 to 64 characters",
            ));
        }
        let schema = schema_of(kind);
        // Biến bắt buộc chỉ đòi ở phần chính của kênh (email: chữ; SMS / ZNS / đẩy: tin ngắn).
        let optional = TemplateSchema::new(
            schema
                .variables
                .iter()
                .map(|variable| Variable::optional(variable.path, variable.description))
                .collect(),
        );
        let main = if needs_short { "short" } else { "body_text" };
        for (field, value) in [
            ("subject", content.subject.as_str()),
            ("body_text", content.body_text.as_str()),
            ("body_html", html),
            ("short", content.short.as_str()),
        ] {
            if value.is_empty() && field != main {
                continue;
            }
            let rules = if field == main { &schema } else { &optional };
            if let Err(error) = self.templates.validate(field, value, rules) {
                if error.fields().is_empty() {
                    return Err(error);
                }
                problems.extend(error.fields().iter().cloned());
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    /// Dựng `content` với dữ liệu `context` cho `channel`. Email: HTML hoàn chỉnh trong khung có
    /// thương hiệu của khách, chân thư huỷ nhận cho tin quảng cáo
    /// (xem trước: link `#` — link thật chỉ sinh lúc gửi).
    pub(crate) async fn render_content(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        channel: Channel,
        locale: &str,
        content: &Content,
        context: &Value,
    ) -> Result<Preview, Error> {
        let engine = &self.templates;
        let subject = engine.render(&content.subject, Output::Text, locale, context)?;
        let text = engine.render(&content.body_text, Output::Text, locale, context)?;
        let short = engine.render(&content.short, Output::Text, locale, context)?;
        let html = if channel == Channel::Email {
            let body = match &content.body_html {
                Some(source) => engine.render(source, Output::Html, locale, context)?,
                None => text_to_html(&text),
            };
            let footer = self.unsubscribe_footer_html(kind, locale, None);
            let brand = self.brand(tenant).await?;
            Some(mail_html(&brand, &subject, &body, footer.as_deref())?)
        } else {
            None
        };
        Ok(Preview { subject, text, html, short })
    }

    /// Chân thư huỷ nhận (HTML) của tin quảng cáo; tin khác: `None`.
    pub(crate) fn unsubscribe_footer_html(
        &self,
        kind: &NotificationKind,
        locale: &str,
        url: Option<&str>,
    ) -> Option<String> {
        if kind.category != Category::Marketing {
            return None;
        }
        let url = url.unwrap_or("#");
        let language = Language::from_tag(locale).unwrap_or(Language::En);
        let footer = UNSUBSCRIBE_FOOTER.render(&self.translations, language, &[("url", url)]);
        Some(format!(
            "<p>{}</p><p><a href=\"{}\">{}</a></p>",
            escape(&footer.text),
            escape(url),
            escape(&footer.subject)
        ))
    }

    /// Bản đang dùng của (loại, kênh, ngôn ngữ), nếu khách đã xuất bản.
    pub(crate) async fn live_content(
        &self,
        tenant: &TenantContext,
        kind: &str,
        channel: &str,
        locale: &str,
    ) -> Result<Option<Content>, Error> {
        let db = tenant.db();
        let read = db.read();
        let Some(live) =
            read.find::<TemplateLive>().filter(live_key(kind, channel, locale)).one().await?
        else {
            return Ok(None);
        };
        let version = read
            .find::<TemplateVersion>()
            .filter(version_key(kind, channel, locale))
            .filter(TemplateVersion::VERSION.eq(live.version))
            .one()
            .await?;
        Ok(version.as_ref().map(Content::from))
    }

    pub(crate) async fn get_draft(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
    ) -> Result<TemplateDraft, Error> {
        require_read(principal)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        tenant
            .db()
            .read()
            .find::<TemplateDraft>()
            .filter(draft_key(kind.key(), channel.as_str(), locale))
            .one()
            .await?
            .ok_or_else(draft_not_found)
    }

    pub(crate) async fn put_draft(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
        content: Content,
    ) -> Result<TemplateDraft, Error> {
        principal.require(&TEMPLATES_MANAGE)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        self.check_content(&kind, channel, &content)?;
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(TemplateDraft {
                tenant_id: TenantKey::new(tenant.id()),
                kind: kind.key().to_owned(),
                channel: channel.as_str().to_owned(),
                locale: locale.to_owned(),
                subject: content.subject,
                body_text: content.body_text,
                body_html: content.body_html,
                short: content.short,
                zns_template_id: content.zns_template_id,
                updated_by: Some(principal.user_id()),
                updated_at: now(),
            })
            .on_conflict_update(
                [
                    TemplateDraft::TENANT_ID.key(),
                    TemplateDraft::KIND.key(),
                    TemplateDraft::CHANNEL.key(),
                    TemplateDraft::LOCALE.key(),
                ],
                [
                    TemplateDraft::SUBJECT.updated(),
                    TemplateDraft::BODY_TEXT.updated(),
                    TemplateDraft::BODY_HTML.updated(),
                    TemplateDraft::SHORT.updated(),
                    TemplateDraft::ZNS_TEMPLATE_ID.updated(),
                    TemplateDraft::UPDATED_BY.updated(),
                    TemplateDraft::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        let payload = events::TemplateUpdated {
            kind: kind.key().to_owned(),
            channel: channel.as_str().to_owned(),
            locale: locale.to_owned(),
            draft: true,
        };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), reference(&kind), &payload)
            .await?;
        let saved = transaction
            .find::<TemplateDraft>()
            .filter(draft_key(kind.key(), channel.as_str(), locale))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a template draft vanished"))?;
        transaction.commit().await?;
        Ok(saved)
    }

    pub(crate) async fn delete_draft(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
    ) -> Result<(), Error> {
        principal.require(&TEMPLATES_MANAGE)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<TemplateDraft>()
            .filter(draft_key(kind.key(), channel.as_str(), locale))
            .exec()
            .await?;
        transaction.commit().await?;
        if deleted == 0 { Err(draft_not_found()) } else { Ok(()) }
    }

    /// Xuất bản bản nháp thành phiên bản mới (không đổi được nữa), dùng ngay, bỏ bản nháp.
    pub(crate) async fn publish_template(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
    ) -> Result<TemplateVersion, Error> {
        principal.require(&TEMPLATES_MANAGE)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        let (key, channel_key) = (kind.key(), channel.as_str());
        let transaction = tenant.db().begin_write().await?;
        let draft = transaction
            .find::<TemplateDraft>()
            .filter(draft_key(key, channel_key, locale))
            .one()
            .await?
            .ok_or_else(draft_not_found)?;
        // Kiểm lại: loại có thể đã đổi schema từ lúc lưu nháp.
        self.check_content(&kind, channel, &Content::from(&draft))?;
        let latest = transaction
            .find::<TemplateVersion>()
            .filter(version_key(key, channel_key, locale))
            .order_desc(TemplateVersion::VERSION)
            .one()
            .await?
            .map_or(0, |row| row.version);
        let at = now();
        let version = TemplateVersion {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            kind: key.to_owned(),
            channel: channel_key.to_owned(),
            locale: locale.to_owned(),
            version: latest + 1,
            subject: draft.subject,
            body_text: draft.body_text,
            body_html: draft.body_html,
            short: draft.short,
            zns_template_id: draft.zns_template_id,
            published_by: Some(principal.user_id()),
            published_at: at,
        };
        transaction.insert(version.clone()).exec().await?;
        set_live(&transaction, tenant, principal, (key, channel_key, locale), version.version)
            .await?;
        transaction
            .delete::<TemplateDraft>()
            .filter(draft_key(key, channel_key, locale))
            .exec()
            .await?;
        transaction
            .delete::<TemplateVersion>()
            .filter(version_key(key, channel_key, locale))
            .filter(TemplateVersion::VERSION.lte(version.version - KEEP_VERSIONS))
            .exec()
            .await?;
        let payload = events::TemplatePublished(events::TemplateVersionRef {
            kind: kind.key().to_owned(),
            channel: channel.as_str().to_owned(),
            locale: locale.to_owned(),
            version: version.version,
        });
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), reference(&kind), &payload)
            .await?;
        transaction.commit().await?;
        Ok(version)
    }

    /// Dùng lại một bản đã xuất bản (bản đó không đổi; không tạo phiên bản mới).
    pub(crate) async fn rollback_template(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
        version: i32,
    ) -> Result<TemplateVersion, Error> {
        principal.require(&TEMPLATES_MANAGE)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        // Loại tin luôn dùng mẫu mặc định: không đưa bản cũ (lưu trước khi khoá) trở lại dùng.
        if locked(&kind) {
            return Err(template_locked());
        }
        let transaction = tenant.db().begin_write().await?;
        let found = transaction
            .find::<TemplateVersion>()
            .filter(version_key(kind.key(), channel.as_str(), locale))
            .filter(TemplateVersion::VERSION.eq(version))
            .one()
            .await?
            .ok_or_else(version_not_found)?;
        set_live(&transaction, tenant, principal, (kind.key(), channel.as_str(), locale), version)
            .await?;
        let payload = events::TemplateRolledBack(events::TemplateVersionRef {
            kind: kind.key().to_owned(),
            channel: channel.as_str().to_owned(),
            locale: locale.to_owned(),
            version,
        });
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), reference(&kind), &payload)
            .await?;
        transaction.commit().await?;
        Ok(found)
    }

    /// Thôi dùng mẫu đã xuất bản (các bản vẫn giữ để quay lại): câu thay thế cũ hay mẫu mặc định
    /// áp lại.
    pub(crate) async fn unpublish_template(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
    ) -> Result<(), Error> {
        principal.require(&TEMPLATES_MANAGE)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<TemplateLive>()
            .filter(live_key(kind.key(), channel.as_str(), locale))
            .exec()
            .await?;
        if deleted == 0 {
            return Err(not_published());
        }
        let payload = events::TemplateUnpublished(events::TemplateRef {
            kind: kind.key().to_owned(),
            channel: channel.as_str().to_owned(),
            locale: locale.to_owned(),
        });
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), reference(&kind), &payload)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub(crate) async fn list_versions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: (&str, &str, &str),
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<Versions, Error> {
        require_read(principal)?;
        let (kind, channel, locale) = self.template_target(target.0, target.1, target.2)?;
        let db = tenant.db();
        let read = db.read();
        // Theo số phiên bản (duy nhất trong một mẫu) rồi id, keyset trong database (index duy nhất
        // `notifications_template_versions_key_idx`).
        let items = read
            .find::<TemplateVersion>()
            .filter(version_key(kind.key(), channel.as_str(), locale))
            .page_by(TemplateVersion::VERSION, |row| row.version, TemplateVersion::ID, page)
            .await?;
        let live = read
            .find::<TemplateLive>()
            .filter(live_key(kind.key(), channel.as_str(), locale))
            .one()
            .await?
            .map(|row| row.version);
        Ok(Versions { items, live })
    }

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
        let read = db.read();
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
        self.render_content(tenant, &kind, channel, locale, &content, &context).await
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
        let rendered = self
            .render_content(tenant, &kind, channel, locale, &content, &sample_of(&kind))
            .await?;
        let subject = format!("[Test] {}", rendered.subject);
        match email {
            Some((mailer, address)) => {
                let mut mail = Mail::new(address, subject, rendered.text);
                if let Some(html) = rendered.html {
                    mail = mail.html(html);
                }
                mailer.send(tenant, mail).await?;
            }
            None => {
                let transaction = tenant.db().begin_write().await?;
                transaction
                    .insert(Inbox {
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
                        created_at: now(),
                    })
                    .exec()
                    .await?;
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

    /// Ghi `template_fallback` vào tin đã phải dùng mẫu mặc định vì mẫu của khách không dựng được.
    pub(crate) async fn mark_fallback(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Message>()
            .set(Message::ERROR_CODE, Some("template_fallback".to_owned()))
            .filter(Message::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await
    }
}

/// Đặt bản đang dùng của mẫu `key` (loại, kênh, ngôn ngữ) là phiên bản `version`.
async fn set_live(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    key: (&str, &str, &str),
    version: i32,
) -> Result<(), Error> {
    transaction
        .insert(TemplateLive {
            tenant_id: TenantKey::new(tenant.id()),
            kind: key.0.to_owned(),
            channel: key.1.to_owned(),
            locale: key.2.to_owned(),
            version,
            updated_by: Some(principal.user_id()),
            updated_at: now(),
        })
        .on_conflict_update(
            [
                TemplateLive::TENANT_ID.key(),
                TemplateLive::KIND.key(),
                TemplateLive::CHANNEL.key(),
                TemplateLive::LOCALE.key(),
            ],
            [
                TemplateLive::VERSION.updated(),
                TemplateLive::UPDATED_BY.updated(),
                TemplateLive::UPDATED_AT.updated(),
            ],
        )
        .exec()
        .await?;
    Ok(())
}

/// Xem mẫu: `notifications.templates.read` hay `notifications.templates.manage`.
pub(crate) fn require_read(principal: &Principal) -> Result<(), Error> {
    if principal.has(&TEMPLATES_READ) { Ok(()) } else { principal.require(&TEMPLATES_MANAGE) }
}

fn reference(kind: &NotificationKind) -> Option<String> {
    Some(format!("notifications.template:{}", kind.key()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::NotificationTemplate;

    const KIND: NotificationKind = NotificationKind::new(
        Category::Transactional,
        &[Channel::Email],
        NotificationTemplate::new("x.y", "Order {code}", "{code} for {name}", "{code}"),
    );

    #[test]
    fn schema_va_du_lieu_mau_suy_tu_mau_mac_dinh() {
        let schema = schema_of(&KIND);
        let paths: Vec<_> = schema.variables.iter().map(|variable| variable.path).collect();
        assert_eq!(paths, ["code", "name", "link"]);
        assert_eq!(sample_of(&KIND)["code"], "[code]");
        const DECLARED: NotificationKind = KIND
            .variables(&[Variable::required("order.code", "Code")])
            .sample(r#"{"order": {"code": "DH1"}}"#);
        assert!(schema_has_root(&schema_of(&DECLARED), "order"));
        assert!(!schema_has_root(&schema_of(&DECLARED), "secret"));
        assert_eq!(sample_of(&DECLARED)["order"]["code"], "DH1");
        assert_eq!(send_context(r#"{"a": 1}"#, None)["link"], "");
    }
}
