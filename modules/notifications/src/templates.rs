//! Dựng nội dung tin: mẫu khách tự soạn đang dùng ([`crate::custom`]), rồi mẫu mặc định theo i18n.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;

use crate::api::{Channel, NotificationKind};
use crate::entity::Message;
use crate::service::{NotificationsService, kind_unknown};

/// Nội dung đã dựng của một tin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rendered {
    pub title: String,
    pub body: String,
    pub short: String,
    /// Phần HTML do khách soạn (đã dựng, đã thoát giá trị; chưa đặt vào khung) — chỉ email.
    pub html: Option<String>,
    /// Mẫu của khách không dựng được lúc gửi: đã dùng mẫu mặc định (`template_fallback`).
    pub fallback: bool,
}

/// Điền `params` vào `template` một lượt, từ trái sang phải (giá trị đã điền không bị thay tiếp).
/// Thiếu giá trị cho một chỗ điền → `None`.
pub(crate) fn fill(template: &str, params: &[(String, String)]) -> Option<String> {
    let mut text = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        text.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let name = after.split_once('}').map(|(name, _)| name).filter(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        match name {
            Some(name) => {
                let (_, value) = params.iter().find(|(key, _)| key == name)?;
                text.push_str(value);
                rest = &after[name.len() + 1..];
            }
            None => {
                text.push('{');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    Some(text)
}

impl NotificationsService {
    /// Nội dung của tin `row`: mẫu khách tự soạn đang dùng (đúng loại, kênh, ngôn ngữ) nếu dựng được, rồi bản
    /// dịch của mẫu mặc định, rồi câu tiếng Anh của mẫu mặc định.
    pub(crate) async fn render(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
    ) -> Result<Rendered, Error> {
        // Mẫu khách tự soạn đang dùng (ngoài transaction). Lỗi dựng → mẫu mặc định, không bỏ tin.
        let mut fallback = false;
        // Hộp thư trong ứng dụng giữ link tương đối; kênh ngoài (email, SMS, push) cần link đầy đủ.
        let link = if row.channel == Channel::InApp.as_str() {
            row.link.clone().filter(|link| self.links.valid(link))
        } else {
            self.links.external(tenant, row.link.as_deref()).await?
        };
        // Tin bảo mật luôn dùng mẫu mặc định (`custom::locked`), kể cả mẫu lưu trước luật này.
        let own = if crate::custom::locked(kind) {
            None
        } else {
            self.live_content(tenant, &row.kind, &row.channel, &row.locale).await?
        };
        if let Some(content) = own {
            let context = crate::custom::send_context(&row.params, link.as_deref());
            match self.render_parts(&content, &row.locale, &context) {
                Ok(rendered) => return Ok(rendered),
                Err(error) => {
                    tracing::warn!(
                        kind = row.kind.as_str(),
                        channel = row.channel.as_str(),
                        error_code = error.code(),
                        "tenant template failed, using the default text"
                    );
                    fallback = true;
                }
            }
        }
        let mut params = NotificationsService::params_of(&row.params);
        // `link` là của bộ kiểm: tham số cùng tên do người gọi đưa vào không được thế chỗ (`fill` lấy giá trị đầu tiên).
        params.retain(|(name, _)| name != "link");
        if let Some(link) = &link {
            params.push(("link".to_owned(), link.clone()));
        }
        let language = Language::from_tag(&row.locale).unwrap_or(Language::En);
        let pick = |part: &str, english: &str| {
            self.translations
                .text(&format!("{}.{part}", kind.key()), language)
                .and_then(|text| fill(text, &params))
                .or_else(|| fill(english, &params))
                .unwrap_or_else(|| english.to_owned())
        };
        let template = kind.template;
        Ok(Rendered {
            title: pick("title", template.title),
            body: pick("body", template.body),
            short: pick("short", template.short),
            html: None,
            fallback,
        })
    }

    /// Dựng các phần của mẫu khách tự soạn bằng bộ dựng của kernel.
    fn render_parts(
        &self,
        content: &crate::custom::Content,
        locale: &str,
        context: &serde_json::Value,
    ) -> Result<Rendered, Error> {
        use autoxide_kernel::unstable::template::Output;
        let engine = &self.templates;
        Ok(Rendered {
            title: engine.render(&content.subject, Output::Text, locale, context)?,
            body: engine.render(&content.body_text, Output::Text, locale, context)?,
            short: engine.render(&content.short, Output::Text, locale, context)?,
            html: match &content.body_html {
                Some(source) => Some(engine.render(source, Output::Html, locale, context)?),
                None => None,
            },
            fallback: false,
        })
    }

    /// Kiểm (loại, kênh, ngôn ngữ) của đường dẫn mẫu; trả loại và ngôn ngữ chuẩn.
    pub(crate) fn template_target(
        &self,
        kind: &str,
        channel: &str,
        locale: &str,
    ) -> Result<(NotificationKind, Channel, &'static str), Error> {
        let found = self.kinds.get(kind).ok_or_else(|| kind_unknown(kind))?;
        let mut problems = Vec::new();
        let channel = Channel::parse(channel).filter(|channel| found.channels.contains(channel));
        if channel.is_none() {
            problems.push(
                FieldError::new("channel", "invalid", "must be one of {channels}").with_param(
                    "channels",
                    found
                        .channels
                        .iter()
                        .map(|channel| channel.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
            );
        }
        let language = Language::from_tag(locale).filter(|language| language.tag() == locale);
        if language.is_none() {
            problems.push(FieldError::new("locale", "invalid", "must be `en` or `vi`"));
        }
        match (channel, language) {
            (Some(channel), Some(language)) if problems.is_empty() => {
                Ok((found, channel, language.tag()))
            }
            _ => Err(Error::validation(problems)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dien_mot_luot_va_bao_thieu() {
        let params = vec![("code".to_owned(), "{x}".to_owned()), ("x".to_owned(), "!".to_owned())];
        assert_eq!(fill("Order {code} {x}", &params).as_deref(), Some("Order {x} !"));
        assert_eq!(fill("Order {missing}", &params), None);
        assert_eq!(fill("a { b } {}", &params).as_deref(), Some("a { b } {}"));
    }
}
