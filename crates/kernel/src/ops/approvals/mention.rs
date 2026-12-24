//! Finding a person in the text of a command: does it name this email address, phone number or record id, and what it
//! reads like with that person, or everyone else, left out.

// Vì sao so chữ chứ không chờ module khai trường nào là dữ liệu cá nhân: `details` chép mọi trường của lệnh, kể cả map tự
// do và trường module quên khai; bỏ sót một trường là dữ liệu của người đó còn lại mà không ai biết. Mọi chỗ không chắc
// đều nghiêng về "có nhắc tới": che hay xoá thừa một bản sao tạm thì vô hại, sót mới là lỗi.

use std::ops::Range;

use serde_json::Value;
use uuid::Uuid;

use crate::privacy::{MASK, Subject};

/// A person to look for.
#[derive(Clone)]
pub(super) enum Person {
    /// Trimmed and lower case.
    Email(String),
    /// The digits of an international number, without `+`.
    Phone(String),
    /// A user, or a person record of a module.
    Id(Uuid),
}

impl Person {
    /// `subject`, already normalized; `None` for a kind of subject this server does not know.
    pub(super) fn of(subject: &Subject) -> Option<Person> {
        match subject {
            Subject::Email(email) => Some(Person::Email(email.to_lowercase())),
            Subject::Phone(phone) => Some(Person::Phone(phone.trim_start_matches('+').to_owned())),
            Subject::Contact(id) | Subject::User(id) => Some(Person::Id(*id)),
        }
    }

    /// Pieces that every text naming the person holds, in this order, in lower case: a cheap `LIKE` before the exact
    /// check in memory. Empty: look at every row.
    pub(super) fn hints(&self) -> Vec<String> {
        match self {
            // Tên miền: phần luôn viết nguyên, kể cả khi `@` thành `%40`. Ngoài ASCII thì `LOWER` của SQLite không đổi chữ.
            Person::Email(email) => email
                .rsplit('@')
                .next()
                .filter(|domain| domain.is_ascii() && !domain.is_empty())
                .map(|domain| vec![domain.to_owned()])
                .unwrap_or_default(),
            // Bảy chữ số cuối, giữa chúng có thể có dấu cách.
            Person::Phone(digits) => {
                digits.chars().skip(digits.len().saturating_sub(7)).map(String::from).collect()
            }
            // Phần đầu chung của dạng có gạch và không gạch.
            Person::Id(id) => vec![id.simple().to_string()[..8].to_owned()],
        }
    }

    /// Whether `text` names the person, as written or percent-encoded.
    pub(super) fn in_text(&self, text: &str) -> bool {
        !self.places(text).is_empty()
            || self.whole(text)
            || decoded(text)
                .is_some_and(|plain| !self.places(&plain).is_empty() || self.whole(&plain))
    }

    /// Whether `value` names the person at any depth, in a key, a text or a number.
    pub(super) fn in_value(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => self.in_text(text),
            Value::Number(number) => self.in_text(&number.to_string()),
            Value::Array(items) => items.iter().any(|item| self.in_value(item)),
            Value::Object(object) => {
                object.iter().any(|(key, value)| self.in_text(key) || self.in_value(value))
            }
            Value::Null | Value::Bool(_) => false,
        }
    }

    /// `text` with the person masked. An id stays: it says which record the command was about, and names nobody once the
    /// record is gone.
    pub(super) fn masked_in(&self, text: &str) -> String {
        if matches!(self, Person::Id(_)) || !self.in_text(text) {
            return text.to_owned();
        }
        let masked = replaced(text, self.places(text));
        if !self.in_text(&masked) {
            return masked;
        }
        // Dạng không che được đúng chỗ (mã hoá `%40`, chữ hoa ngoài ASCII): bỏ cả khúc giữa hai dấu `/` hay dấu cách.
        let pieces = masked.split_inclusive(['/', ' ']).map(|piece| {
            let word = piece.trim_end_matches(['/', ' ']);
            if self.in_text(word) {
                format!("{MASK}{}", &piece[word.len()..])
            } else {
                piece.to_owned()
            }
        });
        let masked: String = pieces.collect();
        if self.in_text(&masked) { MASK.to_owned() } else { masked }
    }

    // `text` bỏ mọi chỗ nêu người đó: phần còn lại nêu ai thì đó là người khác.
    fn cut_from(&self, text: &str) -> String {
        replaced(text, self.places(text))
    }

    // Vị trí của người đó trong `text`, theo thứ tự; chữ hoa ngoài ASCII do `whole` lo.
    fn places(&self, text: &str) -> Vec<Range<usize>> {
        match self {
            Person::Email(email) => {
                // `to_ascii_lowercase` giữ nguyên độ dài nên vị trí dùng được trên bản gốc.
                let lower = text.to_ascii_lowercase();
                lower
                    .match_indices(email.as_str())
                    .map(|(at, found)| at..at + found.len())
                    .filter(|range| email_ends(text, range))
                    .collect()
            }
            Person::Phone(digits) => phones(text, |found| same_phone(found, digits)),
            Person::Id(id) => {
                let lower = text.to_ascii_lowercase();
                let mut found: Vec<_> = [id.hyphenated().to_string(), id.simple().to_string()]
                    .iter()
                    .flat_map(|form| lower.match_indices(form.as_str()))
                    .map(|(at, found)| at..at + found.len())
                    .collect();
                found.sort_by_key(|range| range.start);
                found
            }
        }
    }

    fn whole(&self, text: &str) -> bool {
        match self {
            Person::Email(email) if !email.is_ascii() => text.to_lowercase().contains(email),
            _ => false,
        }
    }
}

/// The fields of a command that may go into the data export of `person`, and the names of those left out.
///
/// A command that names nobody else goes out whole. Otherwise only what names the person does: exporting too little is
/// said (`left_out`, paths such as `contact.name` or `to[]`), exporting somebody else's data cannot be undone. Somebody else is any other email address, phone
/// number or UUID; a name standing alone is not recognized, so staff read an export before handing it over.
pub(super) fn fields_about(
    person: &Person,
    fields: Vec<(String, Value)>,
) -> (Vec<(String, Value)>, Vec<String>) {
    if !fields.iter().any(|(name, value)| other_in(person, name) || names_other(person, value)) {
        return (fields, Vec::new());
    }
    let (mut kept, mut left_out) = (Vec::new(), Vec::new());
    for (name, value) in fields {
        let shown = others_masked(person, &name);
        if let Some(value) = entry_about(person, &name, value, &shown, &mut left_out) {
            kept.push((shown, value));
        }
    }
    // Danh sách trăm người nhận: nói một lần là đã bỏ phần tử của người khác.
    left_out.sort();
    left_out.dedup();
    (kept, left_out)
}

// Phần của trường `name` nói về người đó; `path` (tên đã che) vào `left_out` khi bỏ.
fn entry_about(
    person: &Person,
    name: &str,
    value: Value,
    path: &str,
    left_out: &mut Vec<String>,
) -> Option<Value> {
    if person.in_text(name) && !names_other(person, &value) {
        return Some(value);
    }
    about(person, value, path, left_out)
}

// Phần của `value` nói về người đó; `None` khi không có gì. Mọi chỗ bỏ đi, ở độ sâu nào, đều ghi vào `left_out`: bản xuất
// thiếu mà không nói thì nhân sự tưởng là đủ.
fn about(person: &Person, value: Value, path: &str, left_out: &mut Vec<String>) -> Option<Value> {
    if !person.in_value(&value) {
        left_out.push(path.to_owned());
        return None;
    }
    // Khúc nhỏ nhất nêu người đó mà không nêu ai khác: giữ nguyên (tên, địa chỉ đứng cạnh email của họ).
    if !names_other(person, &value) {
        return Some(value);
    }
    match value {
        Value::String(text) => Some(Value::String(others_masked(person, &text))),
        Value::Array(items) => {
            let path = format!("{path}[]");
            let kept = items.into_iter().filter_map(|item| about(person, item, &path, left_out));
            Some(Value::Array(kept.collect()))
        }
        Value::Object(object) => {
            let mut kept = serde_json::Map::new();
            for (key, value) in object {
                let shown = others_masked(person, &key);
                let path = format!("{path}.{shown}");
                if let Some(value) = entry_about(person, &key, value, &path, left_out) {
                    kept.insert(shown, value);
                }
            }
            Some(Value::Object(kept))
        }
        other => Some(other),
    }
}

/// `text` with every email address and phone number but the person's masked.
pub(super) fn others_masked(person: &Person, text: &str) -> String {
    // Quét từng khúc GIỮA các chỗ nêu người đó: `to=ada@…&cc=bob@…` là một chuỗi ký tự hợp lệ cho tên hộp thư, quét cả câu thì
    // địa chỉ sau nuốt luôn địa chỉ trước.
    let mut masked = String::with_capacity(text.len());
    let mut at = 0;
    for range in person.places(text) {
        if range.start < at {
            continue;
        }
        let gap = &text[at..range.start];
        masked.push_str(&replaced(gap, anyone(gap)));
        masked.push_str(&text[range.clone()]);
        at = range.end;
    }
    masked.push_str(&replaced(&text[at..], anyone(&text[at..])));
    // Người khác ở dạng `%40`: không che được đúng chỗ, bỏ cả câu.
    let hidden = decoded(&masked).is_some_and(|plain| !anyone(&person.cut_from(&plain)).is_empty());
    if hidden { MASK.to_owned() } else { masked }
}

// Có ai khác (email, số điện thoại, UUID) trong `value`, ở mọi độ sâu, kể cả tên khoá.
fn names_other(person: &Person, value: &Value) -> bool {
    match value {
        Value::String(text) => other_in(person, text),
        Value::Number(number) => other_in(person, &number.to_string()),
        Value::Array(items) => items.iter().any(|item| names_other(person, item)),
        Value::Object(object) => {
            object.iter().any(|(key, value)| other_in(person, key) || names_other(person, value))
        }
        Value::Null | Value::Bool(_) => false,
    }
}

fn other_in(person: &Person, text: &str) -> bool {
    let found = |text: &str| {
        let rest = person.cut_from(text);
        !anyone(&rest).is_empty() || without_ids(&rest) != rest
    };
    found(text) || decoded(text).is_some_and(|plain| found(&plain))
}

/// The path of a command with every segment that names a person (an email address or a phone number) masked; `None`
/// when no segment does.
pub(super) fn path_without_people(path: &str) -> Option<String> {
    let names = |segment: &str| {
        !everyone(segment).is_empty()
            || decoded(segment).is_some_and(|plain| !everyone(&plain).is_empty())
    };
    path.split('/').any(names).then(|| {
        path.split('/')
            .map(|segment| if names(segment) { MASK } else { segment })
            .collect::<Vec<_>>()
            .join("/")
    })
}

/// Whether `text` holds an email address. (A phone number looks like many record codes, so it is not a sure sign.)
pub(super) fn holds_email(text: &str) -> bool {
    everyone(text).iter().any(|range| text[range.clone()].contains('@'))
}

/// Every sure email address and phone number in `text`.
fn everyone(text: &str) -> Vec<Range<usize>> {
    people_in(text, false)
}

/// Whatever may be somebody's address or number: for what must not leave with another person's export.
fn anyone(text: &str) -> Vec<Range<usize>> {
    people_in(text, true)
}

/// Every email address and phone number in `text`; `bare`: a run of 10 to 15 digits counts as a number too.
fn people_in(text: &str, bare: bool) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    for (at, _) in text.match_indices('@') {
        let start = text[..at]
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric() || ".!#$&'*+-/=?^_`{|}~%".contains(*c))
            .last()
            .map(|(start, _)| start);
        let host: usize = text[at + 1..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '-'))
            .map(char::len_utf8)
            .sum();
        let host = text[at + 1..at + 1 + host].trim_end_matches(['.', '-']);
        if let Some(start) = start
            && host.contains('.')
        {
            found.push(start..at + 1 + host.len());
        }
    }
    found.extend(phones(text, |digits| {
        let international = digits.strip_prefix('+').or_else(|| digits.strip_prefix("00"));
        match international {
            Some(number) => (8..=15).contains(&number.len()) && !number.starts_with('0'),
            // Số nội địa: 0 rồi 8–10 chữ số.
            None => {
                (digits.starts_with('0') && (9..=11).contains(&digits.len()))
                    || (bare && (10..=15).contains(&digits.len()))
            }
        }
    }));
    found
}

/// The runs of digits in `text` that `wanted` accepts, the usual separators skipped (`+84 912.345-678`). `wanted` gets the
/// digits, with a leading `+` when written.
fn phones(text: &str, wanted: impl Fn(&str) -> bool) -> Vec<Range<usize>> {
    let text = &without_ids(text);
    let bytes = text.as_bytes();
    // Từng nhóm chữ số liền nhau.
    let mut groups: Vec<Range<usize>> = Vec::new();
    let mut start = None;
    for at in 0..=bytes.len() {
        let digit = bytes.get(at).is_some_and(u8::is_ascii_digit);
        match (digit, start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                groups.push(from..at);
                start = None;
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    let mut index = 0;
    while index < groups.len() {
        let first = groups[index].clone();
        let plus = first.start > 0 && bytes[first.start - 1] == b'+';
        let mut digits = String::from(if plus { "+" } else { "" });
        let mut next = index + 1;
        let mut longest = None;
        for (at, group) in groups.iter().enumerate().skip(index) {
            // Nhóm sau chỉ nối vào khi giữa hai nhóm là dấu ngăn thường dùng trong số điện thoại.
            let linked = at == index || {
                let between = &text[groups[at - 1].end..group.start];
                between.chars().count() <= 3 && between.chars().all(separates)
            };
            if !linked || digits.len() + group.len() > 18 {
                break;
            }
            digits.push_str(&text[group.clone()]);
            // Lấy dải DÀI nhất còn hợp lệ: dừng ngay khi đủ chữ số thì sót đuôi (`••• 321`).
            if wanted(&digits) {
                longest = Some(first.start - usize::from(plus)..group.end);
                next = at + 1;
            }
        }
        found.extend(longest);
        index = next;
    }
    found
}

// Dấu ngăn trong số điện thoại, cả khoảng trắng không ngắt, gạch dài và ký tự rộng bằng 0 khi chép từ web hay Word.
fn separates(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '.' | '-' | '(' | ')' | '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2010}'..='\u{2015}' | '\u{2060}' | '\u{2212}')
}

// UUID thay bằng chữ `x` cùng độ dài: các nhóm số của nó, nối bằng `-`, trông như số điện thoại.
fn without_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let id = [36, 32]
            .into_iter()
            .find(|&length| rest.get(..length).is_some_and(|part| Uuid::try_parse(part).is_ok()));
        let length = id.unwrap_or(first.len_utf8());
        if id.is_some() {
            out.push_str(&"x".repeat(length));
        } else {
            out.push(first);
        }
        rest = &rest[length..];
    }
    out
}

// `digits` (có thể có `+`) là số `number` (E.164 không `+`): dạng quốc tế, dạng `00…`, hay dạng nội địa `0…` không nói mã nước.
fn same_phone(digits: &str, number: &str) -> bool {
    let bare = digits.strip_prefix('+').unwrap_or(digits);
    if bare == number || bare.strip_prefix("00") == Some(number) {
        return true;
    }
    bare.strip_prefix('0').is_some_and(|national| {
        national.len() >= 7
            && number.strip_suffix(national).is_some_and(|country| (1..=3).contains(&country.len()))
    })
}

// Địa chỉ đứng riêng, không phải khúc giữa của địa chỉ dài hơn (`xada@example.com`, `ada@example.com.vn`). Chỗ mập mờ
// (`_ada@example.com_` của markdown, `\\nada@…` của JSON lồng trong chuỗi, `….com.Next` thiếu dấu cách) tính là nêu người đó.
fn email_ends(text: &str, range: &Range<usize>) -> bool {
    let before = &text[..range.start];
    let bare = before.trim_end_matches(['_', '-']);
    let escape = ["\\n", "\\r", "\\t"].iter().any(|escape| before.ends_with(escape));
    let starts = escape
        || !bare.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '%' | '+'));
    let mut after = text[range.end..].chars();
    let ends = match after.next() {
        None => true,
        // `.Next` là câu sau thiếu dấu cách; `.VN` là tên miền dài hơn, của người khác.
        Some('.') => match after.next() {
            Some(c) if c.is_uppercase() => after.next().is_some_and(char::is_lowercase),
            other => other.is_none_or(|c| !c.is_alphanumeric()),
        },
        Some(c) => !(c.is_ascii_alphanumeric() || c == '-'),
    };
    starts && ends
}

fn replaced(text: &str, mut ranges: Vec<Range<usize>>) -> String {
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for range in ranges {
        if range.start < at {
            // Chồng lên chỗ vừa che (số điện thoại trong tên hộp thư): bỏ luôn phần đuôi.
            at = at.max(range.end);
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push_str(MASK);
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

// `text` sau khi giải `%XX`; `None` khi không có gì để giải.
fn decoded(text: &str) -> Option<String> {
    if !text.contains('%') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ada() -> Person {
        Person::Email("ada@example.com".to_owned())
    }

    fn phone() -> Person {
        Person::Phone("84912345678".to_owned())
    }

    #[test]
    fn nhan_ra_email_dung_nguoi() {
        for text in [
            "ada@example.com",
            "Ada <ADA@Example.com>",
            "mailto:ada@example.com?subject=x",
            "/api/v1/x/ada%40example.com",
            "write to ada@example.com.",
            "'ada@example.com'",
            "_ada@example.com_",
            r"dear\nada@example.com",
            "ghi ada@example.com.Xong",
            "邮件ada@example.com",
        ] {
            assert!(ada().in_text(text), "{text}");
        }
        for text in [
            "xada@example.com",
            "ada@example.com.vn",
            "ADA@EXAMPLE.COM.VN",
            "ada@example.community",
            "ada",
        ] {
            assert!(!ada().in_text(text), "{text}");
        }
    }

    #[test]
    fn nhan_ra_so_dien_thoai_moi_cach_viet() {
        for text in [
            "+84912345678",
            "0084 912 345 678",
            "84912345678",
            "0912.345.678",
            "call (0912) 345-678 at 9",
            "room 12, +84 912 345 678",
            "+84\u{a0}912\u{a0}345\u{a0}678",
            "0912\u{2011}345\u{2013}678",
        ] {
            assert!(phone().in_text(text), "{text}");
        }
        assert!(phone().in_value(&json!({"phone": 84912345678_u64})));
        for text in ["0912345679", "912345678", "10912345678", "order 2026"] {
            assert!(!phone().in_text(text), "{text}");
        }
    }

    #[test]
    fn nhan_ra_id_ca_hai_dang() {
        let id = Uuid::now_v7();
        let person = Person::Id(id);
        assert!(person.in_text(&format!("/x/{}", id.to_string().to_uppercase())));
        assert!(person.in_value(&json!([{ "a": id.simple().to_string() }])));
        assert!(!person.in_text(&Uuid::now_v7().to_string()));
        // ID không bị che: nó chỉ nói lệnh về bản ghi nào.
        assert_eq!(person.masked_in(&format!("DELETE /x/{id}")), format!("DELETE /x/{id}"));
    }

    #[test]
    fn dau_hieu_loc_so_bo_co_trong_moi_dang_viet() {
        let holds = |person: Person, text: &str| {
            let (mut rest, mut all) = (text.to_lowercase(), true);
            for hint in person.hints() {
                match rest.find(&hint) {
                    Some(at) => rest = rest.split_off(at + hint.len()),
                    None => all = false,
                }
            }
            all
        };
        assert!(holds(ada(), "x/ADA%40EXAMPLE.com"));
        assert!(holds(phone(), "(0912) 345-678"));
        let id = Uuid::now_v7();
        assert!(
            holds(Person::Id(id), &id.to_string())
                && holds(Person::Id(id), &id.simple().to_string())
        );
    }

    #[test]
    fn che_dung_nguoi_giu_phan_con_lai() {
        assert_eq!(
            ada().masked_in("mail ADA@example.com, bob@example.com"),
            "mail •••, bob@example.com"
        );
        assert_eq!(phone().masked_in("ring 0912 345 678 today"), "ring ••• today");
        // Dạng mã hoá: bỏ cả khúc đường dẫn, phần còn lại vẫn nói lệnh gì.
        assert_eq!(ada().masked_in("GET /x/ada%40example.com/y"), "GET /x/•••/y");
        assert_eq!(ada().masked_in("nothing here"), "nothing here");
    }

    fn shown(person: &Person, command: Value) -> (Value, Vec<String>) {
        let Value::Object(object) = command else { panic!("not an object") };
        let (kept, left_out) = fields_about(person, object.into_iter().collect());
        (Value::Object(kept.into_iter().collect()), left_out)
    }

    #[test]
    fn ban_xuat_khong_mang_nguoi_khac() {
        // Không nêu ai khác: cả lệnh.
        let alone = json!({"to": "ada@example.com", "name": "Ada", "count": 3});
        assert_eq!(shown(&ada(), alone.clone()), (alone, vec![]));
        // Hồ sơ người khác ở trường cấp một, lồng sâu, trong map có khoá là email; danh sách người nhận.
        let (kept, left_out) = shown(
            &ada(),
            json!({
                "to": ["ada@example.com", "bob@example.com", {"name": "Eve", "emails": ["eve@example.com"]}],
                "contact": {"name": "Bob", "address": "1 Road", "email": "bob@example.com"},
                "people": {"ada@example.com": {"name": "Ada"}, "bob@example.com": {"name": "Bob"}},
                "cards": [{"name": "Ada", "email": "ada@example.com"}, {"name": "Bob", "emails": ["bob@example.com"]}],
                "query": "to=ada@example.com&cc=bob@example.com",
                "note": "bob@example.com asked, or +84 987 654 321",
                "mixed": "ada@example.com or +84 987 654 321, 84987654321",
            }),
        );
        assert_eq!(
            kept,
            json!({
                "to": ["ada@example.com"],
                "people": {"ada@example.com": {"name": "Ada"}},
                "cards": [{"name": "Ada", "email": "ada@example.com"}],
                "query": "to=ada@example.com•••",
                "mixed": "ada@example.com or •••, •••",
            })
        );
        assert_eq!(left_out, ["cards[]", "contact", "note", "people.•••", "to[]"]);
        // Phần của chính họ bị bỏ vì đứng cạnh một ID khác: nói rõ là gì.
        let card =
            json!({"contact": {"id": Uuid::now_v7(), "name": "Ada", "email": "ada@example.com"}});
        let (kept, left_out) = shown(&ada(), card);
        assert_eq!(kept, json!({"contact": {"email": "ada@example.com"}}));
        assert_eq!(left_out, ["contact.id", "contact.name"]);
        // Số viết trần của người khác.
        let bare = json!({"to": "ada@example.com", "name": "Bob", "phone": "84987654321"});
        assert_eq!(shown(&ada(), bare).0, json!({"to": "ada@example.com"}));
        // Thân phẳng của người khác, nêu người đó ở một trường.
        let flat =
            json!({"name": "Bob", "email": "bob@example.com", "referred_by": "ada@example.com"});
        assert_eq!(shown(&ada(), flat).0, json!({"referred_by": "ada@example.com"}));
        // Dạng mã hoá của người khác.
        assert_eq!(others_masked(&ada(), "/x/bob%40example.com/ada%40example.com"), "•••");
    }

    #[test]
    fn ban_xuat_theo_id_khong_mang_ho_so_cua_id_khac() {
        let (mine, other) = (Uuid::now_v7(), Uuid::now_v7());
        let rows = json!({"rows": [{"user_id": mine, "pay": 1}, {"user_id": other, "name": "Bob", "pay": 2}]});
        let person = Person::Id(mine);
        assert_eq!(shown(&person, rows).0, json!({"rows": [{"user_id": mine, "pay": 1}]}));
        let simple = json!({"a": mine, "b": {"id": other.simple().to_string(), "pay": 2}});
        assert_eq!(shown(&person, simple), (json!({"a": mine}), vec!["b".to_owned()]));
    }

    #[test]
    fn duong_dan_khong_giu_nguoi() {
        assert_eq!(
            path_without_people("/api/v1/x/ada%40example.com/y").as_deref(),
            Some("/api/v1/x/•••/y")
        );
        assert_eq!(path_without_people("/api/v1/x/+84912345678").as_deref(), Some("/api/v1/x/•••"));
        assert_eq!(path_without_people(&format!("/api/v1/x/{}", Uuid::now_v7())), None);
        assert_eq!(path_without_people("/api/v1/x/2026-12-24"), None);
        assert_eq!(path_without_people("/x/01904321-0123-7456-8912-012345678912"), None);
    }
}
