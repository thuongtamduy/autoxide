//! Dựng thư MIME của một job `mail.send`.

use autoxide_kernel::error::Error;
use lettre::address::Envelope;
use lettre::message::header::ContentType;
use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::{Address, Message};

use crate::attachments::Loaded;
use crate::service::SendMail;

/// Header đánh dấu thư tự động (RFC 3834).
const AUTO_SUBMITTED: &str = "Auto-Submitted";

/// Dựng thư của một job: header `To` / `Cc` như thư gốc, envelope CHỈ có người nhận `rcpt` của job — không bao giờ có
/// header `Bcc` (người nhận bcc chỉ nằm trong envelope của job của chính họ). `token`: phần trước `@` của `Message-ID`
/// (`None`: job cũ, `lettre` tự sinh).
pub(crate) fn compose(
    mail: &SendMail,
    token: Option<String>,
    (from, envelope_from): (Mailbox, Address),
    to: Mailbox,
    rcpt: Mailbox,
    loaded: Vec<Loaded>,
) -> Result<Message, Error> {
    let envelope = Envelope::new(Some(envelope_from), vec![rcpt.email])
        .map_err(|error| Error::internal(format!("cannot build the envelope: {error}")))?;
    let message_id = token.map(|token| format!("<{token}@{}>", from.email.domain()));
    let mut builder = Message::builder()
        .from(from)
        .to(to)
        .subject(mail.subject.clone())
        .envelope(envelope)
        .message_id(message_id);
    for cc in &mail.cc {
        let cc = cc
            .parse()
            .map_err(|error| Error::internal(format!("the cc address is invalid: {error}")))?;
        builder = builder.cc(cc);
    }
    if let Some(reply_to) = &mail.reply_to {
        let reply_to = reply_to.parse().map_err(|error| {
            Error::internal(format!("the reply-to address is invalid: {error}"))
        })?;
        builder = builder.reply_to(reply_to);
    }
    for (name, value) in &mail.headers {
        let name = HeaderName::new_from_ascii(name.clone())
            .map_err(|error| Error::internal(format!("invalid header name: {error}")))?;
        builder = builder.raw_header(HeaderValue::new(name, value.clone()));
    }
    // Mọi thư của máy chủ do hệ thống gửi (RFC 3834 §5): hộp thư trả lời tự động (vắng mặt, máy chủ danh sách) không trả
    // lời, tránh vòng thư qua lại. Bên gửi đã tự đặt thì giữ giá trị của họ.
    if !mail.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(AUTO_SUBMITTED)) {
        let name = HeaderName::new_from_ascii_str(AUTO_SUBMITTED);
        builder = builder.raw_header(HeaderValue::new(name, "auto-generated".to_owned()));
    }
    let text = mail.text.clone();
    let body = match &mail.html {
        Some(html) => Ok(MultiPart::alternative_plain_html(text, html.clone())),
        None => Err(SinglePart::plain(text)),
    };
    let built = if loaded.is_empty() {
        match body {
            Ok(alternative) => builder.multipart(alternative),
            Err(plain) => builder.singlepart(plain),
        }
    } else {
        let mut mixed = match body {
            Ok(alternative) => MultiPart::mixed().multipart(alternative),
            Err(plain) => MultiPart::mixed().singlepart(plain),
        };
        for file in loaded {
            mixed = mixed.singlepart(attachment_part(file)?);
        }
        builder.multipart(mixed)
    };
    built.map_err(|error| Error::internal(format!("cannot build the mail: {error}")))
}

/// Phần đính kèm: tên đã làm sạch; Content-Type không đọc được thì `application/octet-stream`.
fn attachment_part(file: Loaded) -> Result<SinglePart, Error> {
    let content_type = ContentType::parse(&file.content_type)
        .or_else(|_| ContentType::parse("application/octet-stream"))
        .map_err(|error| Error::internal(format!("content type: {error}")))?;
    Ok(Attachment::new(file.name).body(file.bytes, content_type))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::Role;

    #[test]
    fn bcc_chi_o_envelope_khong_o_header() {
        let mail = SendMail {
            to: "Ada <ada@example.com>".to_owned(),
            cc: vec!["bob@example.com".to_owned()],
            rcpt: Some("spy@example.com".to_owned()),
            copy: Some("bcc".to_owned()),
            subject: "Invoice".to_owned(),
            text: "Hello".to_owned(),
            html: None,
            reply_to: None,
            headers: Vec::new(),
            dedupe_key: None,
            attachments: Vec::new(),
            on_behalf_of: None,
            account: false,
            to_user: None,
            recheck: false,
            message_id: Some(uuid::Uuid::nil()),
            private: false,
        };
        let loaded = vec![Loaded {
            name: crate::attachments::safe_name("in\r\nBcc: eve@example.com.pdf"),
            content_type: "not a type".to_owned(),
            bytes: b"%PDF".to_vec(),
        }];
        let message = compose(
            &mail,
            mail.message_id.map(|id| id.to_string()),
            (
                "Shop <no-reply@shop.example>".parse().unwrap(),
                "bounces@mail.example".parse().unwrap(),
            ),
            mail.to.parse().unwrap(),
            "spy@example.com".parse().unwrap(),
            loaded,
        )
        .unwrap();
        let to: Vec<String> = message.envelope().to().iter().map(ToString::to_string).collect();
        assert_eq!(to, ["spy@example.com"]);
        // Envelope sender (thư báo dội về đây) tách khỏi `From`; mọi thư mang `Auto-Submitted` (RFC 3834).
        assert_eq!(message.envelope().from().unwrap().to_string(), "bounces@mail.example");
        let text = String::from_utf8(message.formatted()).unwrap();
        assert!(!text.contains("spy@example.com"), "{text}");
        assert!(!text.to_lowercase().contains("\nbcc:"), "{text}");
        assert!(text.contains("Cc: bob@example.com"), "{text}");
        assert!(text.contains("From: Shop <no-reply@shop.example>"), "{text}");
        assert!(text.contains("Auto-Submitted: auto-generated"), "{text}");
        assert!(text.contains("application/octet-stream"), "{text}");
        assert!(
            text.contains("Message-ID: <00000000-0000-0000-0000-000000000000@shop.example>"),
            "{text}"
        );
        assert_eq!((mail.recipient(), mail.copy()), ("spy@example.com", Role::Bcc));
    }
}
