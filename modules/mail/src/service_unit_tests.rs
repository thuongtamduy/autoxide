//! Test đơn vị của `service.rs` (tách ra file riêng, chỉ di chuyển code).

use super::*;

#[test]
fn dia_chi_la_bi_tu_choi_va_khoa_chong_trung() {
    assert!(mailbox_ok("Ada <ada@example.com>"));
    assert!(!mailbox_ok("\"<owner@shop.example>\"@evil.com"));
    assert!(!mailbox_ok("ada@example.com\r\nBcc: x@example.com"));
    let long = "k".repeat(400);
    let key = unique_key(&long, Role::Bcc, "ada@example.com");
    assert!(key.len() <= 200, "{key}");
    assert_eq!(unique_key("x:1", Role::To, "ada@example.com"), "mail:x:1");
    assert_eq!(
        unique_key("x:1", Role::Cc, "ada@example.com"),
        unique_key("x:1", Role::Bcc, "ada@example.com")
    );
}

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
        message_id: Some(uuid::Uuid::nil()),
    };
    let loaded = vec![Loaded {
        name: crate::attachments::safe_name("in\r\nBcc: eve@example.com.pdf"),
        content_type: "not a type".to_owned(),
        bytes: b"%PDF".to_vec(),
    }];
    let message = compose(
        &mail,
        mail.message_id.map(|id| id.to_string()),
        "Shop <no-reply@shop.example>".parse().unwrap(),
        mail.to.parse().unwrap(),
        "spy@example.com".parse().unwrap(),
        loaded,
    )
    .unwrap();
    let to: Vec<String> = message.envelope().to().iter().map(ToString::to_string).collect();
    assert_eq!(to, ["spy@example.com"]);
    let text = String::from_utf8(message.formatted()).unwrap();
    assert!(!text.contains("spy@example.com"), "{text}");
    assert!(!text.to_lowercase().contains("\nbcc:"), "{text}");
    assert!(text.contains("Cc: bob@example.com"), "{text}");
    assert!(text.contains("application/octet-stream"), "{text}");
    assert!(
        text.contains("Message-ID: <00000000-0000-0000-0000-000000000000@shop.example>"),
        "{text}"
    );
    assert_eq!((mail.recipient(), mail.copy()), ("spy@example.com", Role::Bcc));
}
