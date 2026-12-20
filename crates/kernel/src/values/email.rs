//! Email addresses submitted by outsiders (sign-ups, contact requests, invitations, ...): normalization and shape
//! checking, one way for every module.
//!
//! The rules are sufficient rather than the full RFC 5322: enough to block junk text and to be sure mail can
//! be delivered. Length is counted in BYTES like the mail sender (`lettre`) and RFC 5321: the whole address
//! is at most [`MAX_LENGTH`] bytes, the part before `@` is 1-64 bytes, the domain has at least one dot, and
//! each label is 1-63 bytes of letters, digits or `-` (not at the start or end of a label). A domain with letters
//! outside ASCII (`ví-dụ.vn`) must be in the canonical IDNA form (UTS 46: lowercase, NFC, no fullwidth or
//! compatibility letters), and its ASCII form (`xn--…`) must fit the same limits. Outside ASCII, the part before `@`
//! takes letters and digits only, unchanged by NFKC (no lone combining mark, symbol, emoji, fullwidth or
//! mathematical letter such as `ｐ`, `𝐚`, `ℓ`), and it has no
//! whitespace, no control character, no invisible character (Unicode `Cf` and `Default_Ignorable_Code_Point`, such as
//! U+202E, U+200D, variation selectors, Hangul fillers; private-use characters and U+FFFD too), no look-alike of `@`
//! or `.`, and none of `<>()[]\\,;:"@`. Each label (a dot-separated part of the local part, a domain label in its
//! Unicode form) keeps to one writing system (Unicode UTS #39, "Highly Restrictive": no Cyrillic `а` inside a Latin
//! word; Latin with Japanese, Korean or Chinese is fine), and, unless the top-level domain belongs to its script, is
//! not made only of letters that look Latin (`аре` in Cyrillic, a UTS #39 whole-script confusable), so an address
//! cannot pass for another one.
//!
//! This is the only email rule of the kernel: `#[validate(email)]` uses it too.

use std::borrow::Cow;

use unicode_normalization::UnicodeNormalization as _;

use crate::error::FieldError;

mod confusable;
mod script;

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
    check(email).is_ok()
}

/// Whether `raw` (as written, before [`normalize`]) is an address [`checked`] accepts: its written form and its
/// normalized form both pass the rules (some letters look Latin only in capitals: `КОТ`). For a value that is not a
/// form field (a recipient list); a form field uses [`checked`], which says what to fix.
pub fn accepts(raw: &str) -> bool {
    refusal(raw).is_none()
}

/// Why `raw` is refused, checking its written form and its normalized form.
fn refusal(raw: &str) -> Option<Refusal> {
    // Kiểm cả dạng người gửi viết (chữ hoa còn nguyên): chỗ gọi có thể dùng tiếp bản gốc (header `To`), và `КОТ` chỉ
    // giống chữ Latin khi viết hoa.
    check(raw.trim()).and_then(|()| check(&normalize(raw))).err()
}

/// Why an address is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    Shape,
    /// A label mixes writing systems.
    MixedScripts,
    /// A label of another script is made only of letters that look Latin.
    Confusable,
}

fn check(email: &str) -> Result<(), Refusal> {
    if !shape_ok(email) {
        return Err(Refusal::Shape);
    }
    let (local, domain) = email.split_once('@').ok_or(Refusal::Shape)?;
    // Tên miền xét ở dạng Unicode (nhãn `xn--` giải ra trước): dạng ASCII che mất chữ trộn hệ.
    let domain: Cow<'_, str> = if domain.is_ascii() && !has_punycode(domain) {
        Cow::Borrowed(domain)
    } else {
        Cow::Owned(idna::domain_to_unicode(domain).0)
    };
    if !local.split('.').chain(domain.split('.')).all(script::single_script) {
        return Err(Refusal::MixedScripts);
    }
    // Đuôi tên miền thuộc chính hệ chữ đó (`.рф`, `.ru`): người đọc chờ hệ chữ ấy, không coi là giả chữ Latin.
    let tld = domain.rsplit('.').next().unwrap_or_default();
    let local_labels = local.split('.').map(|label| (label, confusable::Part::Local));
    let domain_labels = domain.split('.').map(|label| (label, confusable::Part::Domain));
    if local_labels
        .chain(domain_labels)
        .any(|(label, part)| confusable::looks_latin_only(label, part, tld))
    {
        return Err(Refusal::Confusable);
    }
    Ok(())
}

/// Whether a label of `domain` is written in ASCII form (`xn--…`).
fn has_punycode(domain: &str) -> bool {
    domain.split('.').any(|label| label.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("xn--")))
}

fn shape_ok(email: &str) -> bool {
    if email.len() > MAX_LENGTH {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else { return false };
    let local_ok = (1..=LOCAL_MAX).contains(&local.len())
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local.chars().all(|c| {
            // Ngoài ASCII chỉ nhận chữ / số (như bên gửi thư `lettre`): dấu kết hợp đứng riêng (dạng NFD — hai địa
            // chỉ trông giống hệt nhau), ký hiệu, emoji bị từ chối.
            let shape =
                if c.is_ascii() { !LOCAL_FORBIDDEN.contains(c) } else { c.is_alphanumeric() };
            shape && !c.is_whitespace() && !c.is_control() && !is_hidden(c)
        });
    // Phần trước `@` có chữ ngoài ASCII phải giữ nguyên qua NFKC, như tên miền giữ nguyên qua IDNA: chữ toán học
    // (`𝐚`), chữ kiểu ký hiệu (`ℓ`), chữ fullwidth (`ｐ`) là bản trông giống của chữ thường và thuộc nhóm "chung mọi hệ
    // chữ", nên phép kiểm một hệ chữ không bắt được (`раураℓ` — Cyrillic + `ℓ` thay `l`).
    let local_ok = local_ok && (local.is_ascii() || local.nfkc().eq(local.chars()));
    local_ok && domain_ok(local.len(), domain)
}

// Tên miền ASCII: các nhãn chữ / số / `-`. Tên miền có chữ ngoài ASCII: phải đúng dạng chuẩn của IDNA (UTS 46) — đổi
// sang ASCII rồi đổi lại ra đúng chuỗi cũ. Nhờ vậy chữ fullwidth (`ｅｘａｍｐｌｅ`), chữ toán học, `²`, `½`, dạng NFD,
// ký tự vô hình đều bị từ chối thay vì thành một địa chỉ khác của cùng hộp thư; dạng ASCII (`xn--…`, thứ máy gửi thư
// dùng) phải vừa giới hạn độ dài.
fn domain_ok(local_len: usize, domain: &str) -> bool {
    // Nhãn `xn--` là tên miền Unicode viết dạng ASCII: cũng kiểm như tên miền Unicode (punycode giải ra ký tự ẩn hay
    // dạng không chuẩn thì bị từ chối).
    let punycode = has_punycode(domain);
    if domain.is_ascii() && !punycode {
        return ascii_domain(domain);
    }
    // IDNA vẫn nhận vài ký tự trông như ô trống (U+2800): chặn cùng tập với phần trước `@`.
    if domain.chars().any(is_hidden) {
        return false;
    }
    let Ok(ascii) = idna::domain_to_ascii_strict(domain) else { return false };
    let (unicode, result) = idna::domain_to_unicode(&ascii);
    // So không phân biệt hoa thường: chỗ gọi trên giá trị chưa chuẩn hoá vẫn nhận `Ví-Dụ.vn` như trước.
    let lower = domain.to_lowercase();
    let canonical = if punycode { ascii == lower } else { unicode == lower };
    result.is_ok()
        && !unicode.chars().any(is_hidden)
        && canonical
        && ascii_domain(&ascii)
        // Giữ cả giới hạn cũ: mỗi nhãn dạng Unicode cũng tối đa 63 byte UTF-8 (module dựa vào nó; bên gửi thư có thể
        // dùng dạng Unicode khi máy chủ nhận hỗ trợ SMTPUTF8).
        && domain.split('.').all(|label| label.len() <= LABEL_MAX)
        && local_len + 1 + ascii.len() <= MAX_LENGTH
}

fn ascii_domain(domain: &str) -> bool {
    let labels: Vec<&str> = domain.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=LABEL_MAX).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

// Ký tự không thấy hay giả dạng trong phần trước `@`. Tự liệt kê thay vì thêm thư viện bảng Unicode: các nhóm này ít
// và hiếm khi đổi (theo Unicode 16).
// - Nhóm `Cf` và `Default_Ignorable_Code_Point`: không hiện ra nhưng đổi cách chữ được hiện hay so (đảo hướng chữ
//   U+202E làm địa chỉ trông như địa chỉ khác, U+200D nối vô hình, bộ chọn biến thể, ký tự lấp Hangul).
// - Vùng dùng riêng (private use), U+FFFD (ký tự thay thế), U+2800 (ô chữ nổi trống): hiện thành ô trống hay dấu hỏi.
// - Ký tự trông như `@` hay `.` (`evil＠bank.com@attacker.com`).
fn is_hidden(c: char) -> bool {
    // Noncharacter (U+FDD0–FDEF, và hai điểm cuối mọi mặt phẳng: …FFFE, …FFFF).
    (u32::from(c) & 0xFFFE) == 0xFFFE
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{0600}'..='\u{0605}'
                | '\u{061C}'
                | '\u{06DD}'
                | '\u{070F}'
                | '\u{0890}'..='\u{0891}'
                | '\u{08E2}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{E000}'..='\u{F8FF}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFD}'
                | '\u{110BD}'
                | '\u{110CD}'
                | '\u{13430}'..='\u{1343F}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{FDD0}'..='\u{FDEF}'
                | '\u{E0000}'..='\u{E0FFF}'
                | '\u{F0000}'..='\u{10FFFF}'
                // Trông như `@` và `.`.
                | '\u{FF20}'
                | '\u{FE6B}'
                | '\u{FF0E}'
                | '\u{FE52}'
                | '\u{3002}'
                | '\u{FF61}'
                | '\u{2024}'
        )
}

/// Error of field `field` when the email has the wrong shape (code `email`).
pub fn invalid(field: &str) -> FieldError {
    FieldError::new(field, "email", "must be an email address like `name@example.com`")
}

/// Error of field `field` when a label of the email mixes writing systems (code `email_mixed_scripts`).
pub fn mixed_scripts(field: &str) -> FieldError {
    FieldError::new(
        field,
        "email_mixed_scripts",
        "mixes letters of different scripts (such as Latin and Cyrillic) in one part of the address; write each \
         part in one script",
    )
}

/// Error of field `field` when a part of the email is written only with letters of another script that look Latin
/// (code `email_confusable`).
pub fn confusable(field: &str) -> FieldError {
    FieldError::new(
        field,
        "email_confusable",
        "has a part written only with letters that look like Latin ones (such as Cyrillic `а`, `р`, `е`), so it can \
         pass for another address; write it in Latin letters",
    )
}

/// The normalized email of `raw`; if it is refused, adds an error of `field` to `problems` (`email`,
/// `email_mixed_scripts` or `email_confusable`) and returns `None` (the service gathers all errors and reports them once).
pub fn checked(raw: &str, field: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    match refusal(raw) {
        None => Some(normalize(raw)),
        Some(Refusal::Shape) => {
            problems.push(invalid(field));
            None
        }
        Some(Refusal::MixedScripts) => {
            problems.push(mixed_scripts(field));
            None
        }
        Some(Refusal::Confusable) => {
            problems.push(confusable(field));
            None
        }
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
            '\u{00AD}',
            '\u{061C}',
            '\u{180E}',
            '\u{200B}',
            '\u{200C}',
            '\u{200D}',
            '\u{200E}',
            '\u{200F}',
            '\u{202A}',
            '\u{202E}',
            '\u{2060}',
            '\u{2066}',
            '\u{2069}',
            '\u{206F}',
            '\u{FEFF}',
            '\u{FFF9}',
            '\u{110BD}',
            '\u{1D173}',
            '\u{E0001}',
            '\u{E0041}',
            '\u{E007F}',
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
        for email in
            ["nguyễn@example.com", "\u{0628}\u{0627}@example.com", "a\u{2070}b@example.com"]
        {
            let blocked = email.chars().any(is_hidden);
            assert!(!blocked, "{email:?}");
        }
        assert!(is_valid("nguyễn@example.com"));
        assert!(is_valid("\u{0628}\u{0627}@example.com"));
    }

    // Ký tự vô hình hay giả dạng ngoài nhóm Cf (kiểm độc lập tìm ra): bị từ chối ở phần trước `@` và ở tên miền.
    #[test]
    fn ky_tu_vo_hinh_va_gia_dang_bi_tu_choi() {
        for c in [
            '\u{034F}',
            '\u{115F}',
            '\u{3164}',
            '\u{FFA0}',
            '\u{17B4}',
            '\u{180B}',
            '\u{FE00}',
            '\u{FE0F}',
            '\u{E0100}',
            '\u{2800}',
            '\u{E000}',
            '\u{FFFD}',
            '\u{FF20}',
            '\u{FE6B}',
            '\u{FF0E}',
            '\u{3002}',
            '\u{2024}',
        ] {
            for email in [format!("na{c}me@example.com"), format!("name@exa{c}mple.com")] {
                assert!(!is_valid(&email), "U+{:04X} in {email:?}", u32::from(c));
            }
        }
        assert!(!is_valid("evil\u{FF20}bank.com@attacker.com"));
        assert!(!is_valid("a\u{FDD0}b@example.com"));
        assert!(!is_valid("a\u{FFFF}b@example.com"));
    }

    // Tên miền Unicode phải ở dạng chuẩn IDNA: dạng khác của cùng tên miền không thành địa chỉ khác.
    #[test]
    fn ten_mien_unicode_phai_o_dang_chuan() {
        assert!(is_valid("name@ví-dụ.vn"));
        assert!(is_valid("name@xn--v-d-0ua.vn"));
        for email in [
            "name@\u{FF45}xample.com",       // ｅ fullwidth
            "name@\u{1D41E}xample.com",      // 𝐞 chữ toán học
            "name@ex\u{00B2}mple.com",       // ²
            "name@\u{00BD}.com",             // ½
            "name@\u{2170}.com",             // ⅰ số La Mã
            "name@vi\u{0301}-du\u{0323}.vn", // dạng NFD
        ] {
            assert!(!is_valid(email), "{email:?}");
        }
        // Nhãn `xn--` giải ra ký tự ẩn hay dạng không chuẩn: từ chối như dạng Unicode của nó.
        assert!(!is_valid("a@xn--example-j06c.com"));
        // Chỗ gọi trên giá trị chưa chuẩn hoá: tên miền Unicode chữ hoa vẫn nhận như trước.
        assert!(is_valid("name@Ví-Dụ.vn"));
        // Nhãn 63 byte UTF-8 nhưng dạng `xn--` dài hơn 63: máy gửi thư không gửi được.
        assert!(!is_valid(&format!("a@{}ệ.com", "a".repeat(60))));
        // Dạng `xn--` ngắn nhưng dạng Unicode quá 63 byte: vẫn từ chối như luật cũ.
        assert!(!is_valid(&format!("a@{}.com", "é".repeat(32))));
    }

    // Ngoài ASCII chỉ chữ / số trước `@`: dạng NFD (dấu kết hợp đứng riêng), ký hiệu, emoji, `i̇` bị từ chối.
    #[test]
    fn ngoai_ascii_chi_chu_va_so_truoc_a_cong() {
        assert!(is_valid("nguyễn@example.com"));
        assert!(is_valid("mário@example.com"));
        for email in [
            "nguye\u{0302}\u{0303}n@example.com",
            "a\u{2122}b@example.com",
            "\u{1F600}@example.com",
            "i\u{0307}@example.com",
        ] {
            assert!(!is_valid(email), "{email:?}");
        }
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

    // Trộn hệ chữ trong một nhãn (chữ `а` Cyrillic giữa chữ Latin…) bị từ chối ở cả phần trước `@` và tên miền, kể cả
    // tên miền viết dạng `xn--`; mỗi nhãn một hệ chữ thì vẫn nhận.
    #[test]
    fn tron_he_chu_trong_mot_nhan_bi_tu_choi() {
        for email in [
            "p\u{0430}ypal@example.com",
            "ada@p\u{0430}ypal.com",
            "ada@xn--pypal-4ve.com",
            "иван\u{0068}@example.com",
            "\u{03B1}lpha@example.com",
            "P\u{0410}YPAL@example.com", // viết hoa, chưa chuẩn hoá
            "ada@XN--PYPAL-4VE.COM",
            "p\u{0430}ypal\u{6771}\u{4EAC}@example.jp", // ngoại lệ Latin + Hán không che được Cyrillic
            "\u{0430}bc\u{30FC}@example.com",           // `ー` thuộc Nhật, không thuộc Cyrillic
            "paypal\u{0661}@example.com",               // chữ số Ả Rập cạnh chữ Latin
        ] {
            assert!(!is_valid(email), "{email:?}");
            let mut problems = Vec::new();
            assert_eq!(checked(email, "email", &mut problems), None);
            assert_eq!(problems[0].code, "email_mixed_scripts", "{email:?}");
        }
        for email in [
            "иван@пример.рф",
            "người.dùng@ví-dụ.vn",
            "ivan.иван@example.com",
            "東京タワー@example.jp",
            "tokyo東京@example.jp",
            "ada@東京.jp",
            "abc\u{30FC}@example.jp",
            "kim\u{AE40}@example.kr",
            "o\u{02BB}zbek@example.uz",
        ] {
            assert!(is_valid(email), "{email:?}");
        }
        // Chữ "chung mọi hệ chữ" trông giống chữ thường: không qua NFKC nguyên vẹn, báo sai dạng.
        for email in [
            "\u{0440}\u{0430}\u{0443}\u{0440}\u{0430}\u{2113}@example.com",
            "p\u{1D41A}ypal@example.com",
            "\u{FF50}aypal@example.com",
        ] {
            assert!(!is_valid(email), "{email:?}");
        }
        // Nhãn trọn một hệ chữ mà mọi chữ trông như chữ Latin: báo `email_confusable`, trừ dưới tên miền cấp cao cùng
        // hệ chữ (`.рф`).
        for email in [
            "\u{0430}\u{0440}\u{0435}@example.com",
            "\u{0410}\u{0420}\u{0415}@example.com",
            "ada@\u{0430}\u{0440}\u{0435}.com",
            "ada@xn--80ak6a.com",
            "ada@\u{03BF}\u{03C1}\u{03BF}.com",
            "\u{041A}\u{041E}\u{0422}@example.com", // `КОТ`: chỉ giống Latin khi viết hoa
            "\u{0430}\u{0440}\u{0435}!@example.com",
            // Mã nước ASCII không miễn cho phần trước `@`; đuôi tự nó giả chữ Latin (`.со` như `.co`) không miễn gì.
            "\u{0430}\u{0440}\u{0435}@example.ru",
            "ada@paypal.\u{0441}\u{043E}",
            "ada@\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.\u{0441}\u{043E}",
            "ada@\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.\u{0441}\u{043E}\u{043C}",
        ] {
            assert!(!is_valid(email), "{email:?}");
            let mut problems = Vec::new();
            assert_eq!(checked(email, "email", &mut problems), None);
            assert_eq!(problems[0].code, "email_confusable", "{email:?}");
        }
        for email in [
            "ada@\u{0430}\u{0440}\u{0435}.ru",
            "ada@\u{0430}\u{0440}\u{0435}.RU",
            "\u{0430}\u{0440}\u{0435}@\u{043F}\u{0440}\u{0438}\u{043C}\u{0435}\u{0440}.\u{0440}\u{0444}",
            "\u{0438}\u{0432}\u{0430}\u{043D}@example.com",
        ] {
            assert!(is_valid(email), "{email:?}");
            assert!(checked(email, "email", &mut Vec::new()).is_some(), "{email:?}");
        }
        // Sai dạng vẫn báo `email`.
        let mut problems = Vec::new();
        checked("nope", "email", &mut problems);
        assert_eq!(problems[0].code, "email");
    }

    // Property test: chuỗi bất kỳ, kể cả Unicode lạ; độ dài đếm theo byte.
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
