//! Email addresses submitted by outsiders (forms, comments, newsletter sign-ups, ...): normalization and shape
//! checking, one way for every module.
//!
//! The rules are sufficient rather than the full RFC 5322: enough to block junk text and to be sure mail can
//! be delivered. Length is counted in BYTES like the mail sender (`lettre`) and RFC 5321: the whole address
//! is at most [`MAX_LENGTH`] bytes, the part before `@` is 1-64 bytes, the domain has at least one dot, and
//! each label is 1-63 bytes of letters, digits or `-` (not at the start or end of a label). The part before `@`
//! has no whitespace, no control or invisible formatting character (Unicode `Cf`: bidi overrides such as U+202E,
//! zero-width joiners such as U+200D) and none of `<>()[]\\,;:"@`.
//!
//! This is the only email rule of the kernel: `#[validate(email)]` uses it too.

use crate::error::FieldError;

/// Maximum length of an address in bytes (RFC 5321: a 256-byte path including `<` and `>`).
pub const MAX_LENGTH: usize = 254;
const LOCAL_MAX: usize = 64;
const LABEL_MAX: usize = 63;
/// Characters not allowed in the part before `@` (special characters of mail headers).
const LOCAL_FORBIDDEN: &str = "<>()[]\\,;:\"@";

/// Email for storing and lookup: surrounding whitespace removed, lowercased.
pub fn normalize(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Whether `email` has the right shape `local-part@domain` under the rules at the top of the module. Call it on
/// a value already passed through [`normalize`].
pub fn is_valid(email: &str) -> bool {
    if email.len() > MAX_LENGTH {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else { return false };
    let local_ok = (1..=LOCAL_MAX).contains(&local.len())
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .chars()
            .all(|c| {
                !c.is_whitespace() && !c.is_control() && !is_format(c) && !LOCAL_FORBIDDEN.contains(c)
            });
    let labels: Vec<&str> = domain.split('.').collect();
    let domain_ok = labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=LABEL_MAX).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        });
    local_ok && domain_ok
}

// Ký tự định dạng (nhóm Unicode `Cf`, theo Unicode 16): không hiện ra nhưng đổi cách chữ được hiện hay so (đảo hướng
// chữ U+202E làm `moc.elpmaxe@…` trông như địa chỉ khác, U+200D nối vô hình tạo hai địa chỉ trông giống hệt nhau). Tự
// liệt kê thay vì thêm thư viện bảng Unicode: nhóm này ít và hiếm khi đổi. Phần tên miền không cần: chỉ nhận chữ, số
// và `-`, mà ký tự `Cf` không phải chữ hay số.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// Error of field `field` when the email has the wrong shape (code `email`).
pub fn invalid(field: &str) -> FieldError {
    FieldError::new(field, "email", "must be an email address like `name@example.com`")
}

/// The normalized email of `raw`; if the shape is wrong, adds an error of `field` to `problems` and returns
/// `None` (the service gathers all errors and reports them once).
pub fn checked(raw: &str, field: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    let email = normalize(raw);
    if is_valid(&email) {
        Some(email)
    } else {
        problems.push(invalid(field));
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dia_chi_hop_le() {
        for email in [
            "ada@example.com",
            "a.b+tag@mail.example.co.uk",
            "x@xn--bcher-kva.example",
            "người.dùng@ví-dụ.vn",
            "o'brien@example.org",
        ] {
            assert!(is_valid(email), "{email}");
        }
    }

    #[test]
    fn dia_chi_sai_dang() {
        for email in [
            "",
            "ada",
            "ada@",
            "@example.com",
            "ada@localhost",
            "ada@@example.com",
            ".ada@example.com",
            "ada.@example.com",
            "a..da@example.com",
            "a da@example.com",
            "a<da@example.com",
            "ada@-example.com",
            "ada@example-.com",
            "ada@exa_mple.com",
            "ada@example..com",
            "ada@example.com.",
        ] {
            assert!(!is_valid(email), "{email:?}");
        }
    }

    // Ký tự định dạng vô hình (Cf) bị từ chối ở mọi vị trí của phần trước `@`; chữ có dấu, chữ của hệ chữ khác (kể cả
    // chữ Ả Rập, nơi U+200C/U+200D hay dùng) không có ký tự Cf thì vẫn nhận.
    #[test]
    fn ky_tu_dinh_dang_bi_tu_choi() {
        let format_chars = [
            '\u{00AD}', '\u{061C}', '\u{180E}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}',
            '\u{202A}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2069}', '\u{206F}', '\u{FEFF}', '\u{FFF9}',
            '\u{110BD}', '\u{1D173}', '\u{E0001}', '\u{E0041}', '\u{E007F}',
        ];
        for c in format_chars {
            for email in [
                format!("{c}name@example.com"),
                format!("na{c}me@example.com"),
                format!("name{c}@example.com"),
                format!("name@exa{c}mple.com"),
            ] {
                assert!(!is_valid(&email), "U+{:04X} in {email:?}", u32::from(c));
            }
        }
        // Ngay sát biên của các khoảng: không phải Cf thì không bị chặn vì luật này.
        for email in ["nguyễn@example.com", "\u{0628}\u{0627}@example.com", "a\u{2065}b@example.com"] {
            let blocked = email.chars().any(is_format);
            assert!(!blocked, "{email:?}");
        }
        assert!(is_valid("nguyễn@example.com"));
        assert!(is_valid("\u{0628}\u{0627}@example.com"));
    }

    #[test]
    fn do_dai_dem_theo_byte() {
        let local = "a".repeat(64);
        assert!(is_valid(&format!("{local}@example.com")));
        assert!(!is_valid(&format!("{local}a@example.com")));
        // 32 chữ `đ` là 32 ký tự nhưng 64 byte: vừa đủ; thêm một chữ thì quá.
        assert!(is_valid(&format!("{}@example.com", "đ".repeat(32))));
        assert!(!is_valid(&format!("{}@example.com", "đ".repeat(33))));
        let label = "b".repeat(63);
        assert!(is_valid(&format!("a@{label}.com")));
        assert!(!is_valid(&format!("a@{label}b.com")));
        // Tổng 254 byte thì nhận, 255 thì không.
        let domain =
            format!("{}.{}.{}.{}", "c".repeat(63), "c".repeat(63), "c".repeat(63), "c".repeat(59));
        let at_limit = format!("ab@{domain}");
        assert_eq!(at_limit.len(), 254);
        assert!(is_valid(&at_limit));
        assert!(!is_valid(&format!("abc@{domain}")));
    }

    #[test]
    fn chuan_hoa_roi_kiem() {
        assert_eq!(normalize("  Ada@Example.COM \n"), "ada@example.com");
        let mut problems = Vec::new();
        assert_eq!(
            checked(" Ada@Example.com ", "email", &mut problems),
            Some("ada@example.com".to_owned())
        );
        assert!(problems.is_empty());
        assert_eq!(checked("nope", "reply_to", &mut problems), None);
        assert_eq!(problems.len(), 1);
        assert_eq!((problems[0].field.as_str(), problems[0].code.as_str()), ("reply_to", "email"));
    }

    // Property test (đặc tả 31 B3): chuỗi bất kỳ, kể cả Unicode lạ; độ dài đếm theo byte.
    proptest::proptest! {
        #[test]
        fn email_bat_bien(raw in "\\PC{0,80}|[a-zA-Z0-9._%+-]{1,70}@[a-z0-9-]{1,70}(\\.[a-z0-9-]{1,70}){1,3}") {
            let email = normalize(&raw);
            proptest::prop_assert_eq!(normalize(&email), email.clone(), "normalize is idempotent");
            if is_valid(&email) {
                proptest::prop_assert!(email.len() <= MAX_LENGTH);
                let (local, domain) = email.split_once('@').unwrap();
                proptest::prop_assert!((1..=LOCAL_MAX).contains(&local.len()));
                proptest::prop_assert!(domain.contains('.'));
                proptest::prop_assert!(domain.split('.').all(|label| (1..=LABEL_MAX).contains(&label.len())));
            }
            let mut problems = Vec::new();
            proptest::prop_assert_eq!(checked(&raw, "email", &mut problems).is_some(), is_valid(&email));
            proptest::prop_assert_eq!(problems.is_empty(), is_valid(&email));
        }
    }
}
