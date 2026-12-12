//! Asking the user for missing input (MCP elicitation, form mode, through the multi round-trip requests of
//! spec 2026-07-28): a tool declares with [`Tool::asks_for`](super::Tool::asks_for) the input fields a
//! person should be asked for when the call leaves them out. The endpoint then answers
//! `resultType: "input_required"` with an `elicitation/create` form for exactly those fields; the client
//! asks the user and calls again with the answer in `inputResponses`, which the endpoint puts into the
//! arguments before the tool runs (validated like any argument).
//!
//! Only plain fields can be asked for (text, number, yes/no, a choice): the form a client shows has no
//! nested objects or lists. Never ask for a password, a key or a payment detail this way: the specification
//! forbids sensitive data in form mode.

use serde_json::{Map, Value, json};

/// What a tool asks the user when fields are missing.
#[derive(Debug, Clone)]
pub struct Elicitation {
    fields: &'static [&'static str],
    message: &'static str,
    /// The `requestedSchema` of the form, built from the tool's input schema.
    schema: Value,
    /// Why the fields cannot be asked for (a startup error), if they cannot.
    problem: Option<String>,
}

// Từ khoá được giữ khi chép schema của một trường sang form: đặc tả chỉ cho chừng này.
const KEPT: [&str; 9] = [
    "title",
    "description",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "enum",
    "format",
    "default",
];
const FORMATS: [&str; 4] = ["email", "uri", "date", "date-time"];
// Từ trong tên trường cho thấy đó là bí mật hay dữ liệu thanh toán. Tách từ ở `_`, `-`, chỗ chữ thường → chữ hoa
// (`apiKey`), chỗ cuối một cụm viết hoa (`APIToken` → `API` + `Token`) và chỗ chữ ↔ số (`cvv2`). So cả từ (và cặp từ
// liền nhau, cho `api_key` / `apiKey` / `private_key`), không so chuỗi con: `shipping` chứa `pin`, `discard` chứa `card`.
// Dùng chung với tóm tắt yêu cầu duyệt (`ops::approvals::details`): trường mang tên này bị che.
const SENSITIVE: [&str; 29] = [
    "password",
    "passwords",
    "passwd",
    "passphrase",
    "passcode",
    "credential",
    "credentials",
    "authorization",
    "cookie",
    "secret",
    "secrets",
    "token",
    "tokens",
    "apikey",
    "privatekey",
    "accesskey",
    "signingkey",
    "recoverycode",
    "recoverycodes",
    "card",
    "cvv",
    "cvc",
    "pin",
    "otp",
    "jwt",
    "bearer",
    "dsn",
    "mnemonic",
    "seed",
];

/// Whether the field name `field` holds a word of [`SENSITIVE`] (`new_password`, `cardNumber`, `APIToken`).
pub(crate) fn sensitive_name(field: &str) -> bool {
    let characters: Vec<char> = field.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    for (index, &character) in characters.iter().enumerate() {
        if !character.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some(&previous) = index.checked_sub(1).and_then(|at| characters.get(at)) {
            let next = characters.get(index + 1).copied();
            let boundary = (previous.is_ascii_lowercase() && character.is_ascii_uppercase())
                || (previous.is_ascii_uppercase()
                    && character.is_ascii_uppercase()
                    && next.is_some_and(|next| next.is_ascii_lowercase()))
                || (previous.is_ascii_alphanumeric()
                    && previous.is_ascii_digit() != character.is_ascii_digit());
            if boundary && !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(character.to_ascii_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    let pairs = words.windows(2).map(|pair| format!("{}{}", pair[0], pair[1]));
    words.iter().cloned().chain(pairs).any(|word| SENSITIVE.contains(&word.as_str()))
}

impl Elicitation {
    /// The form for `fields` of the input schema `input`, introduced by the English sentence `message`.
    pub(super) fn new(
        fields: &'static [&'static str],
        message: &'static str,
        input: &Value,
    ) -> Self {
        let mut properties = Map::new();
        let mut problem = None;
        for field in fields {
            match input.pointer(&format!("/properties/{field}")).and_then(form_field) {
                Some(schema) => {
                    properties.insert((*field).to_owned(), schema);
                }
                None => {
                    problem = Some(format!(
                        "asks for `{field}`, which is not a plain text, number, yes/no or choice field \
                         of its input"
                    ));
                }
            }
        }
        if fields.is_empty() {
            problem = Some("asks for no field".to_owned());
        }
        // Đặc tả cấm hỏi dữ liệu nhạy cảm (mật khẩu, key, token, thanh toán) bằng form: chặn ngay lúc khởi động.
        for field in fields {
            let format =
                input.pointer(&format!("/properties/{field}/format")).and_then(Value::as_str);
            let secret = sensitive_name(field);
            if secret || format == Some("password") {
                problem = Some(format!(
                    "asks for `{field}`, which looks like a secret: a form must never ask for a \
                     password, key, token or payment detail"
                ));
            }
        }
        let schema = json!({"type": "object", "properties": properties, "required": fields});
        Elicitation { fields, message, schema, problem }
    }

    /// The fields asked for.
    pub fn fields(&self) -> &'static [&'static str] {
        self.fields
    }

    /// The sentence shown to the user.
    pub fn message(&self) -> &'static str {
        self.message
    }

    /// The `requestedSchema` of the form.
    pub fn schema(&self) -> &Value {
        &self.schema
    }

    pub(super) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// The asked fields missing (absent or `null`) from `arguments`.
    pub fn missing(&self, arguments: &Value) -> Vec<&'static str> {
        self.fields
            .iter()
            .copied()
            .filter(|field| arguments.get(*field).is_none_or(Value::is_null))
            .collect()
    }
}

/// The form schema of one input field: one plain type (an `Option` field's `null` dropped), only the keywords
/// the specification allows; `None` when the field cannot be in a form.
fn form_field(schema: &Value) -> Option<Value> {
    let object = schema.as_object()?;
    let kind = match object.get("type")? {
        Value::String(kind) => kind.clone(),
        Value::Array(kinds) => {
            let plain: Vec<&str> =
                kinds.iter().filter_map(Value::as_str).filter(|kind| *kind != "null").collect();
            match plain.as_slice() {
                [kind] => (*kind).to_owned(),
                _ => return None,
            }
        }
        _ => return None,
    };
    if !matches!(kind.as_str(), "string" | "number" | "integer" | "boolean") {
        return None;
    }
    let mut field = Map::new();
    field.insert("type".to_owned(), Value::String(kind));
    for key in KEPT {
        let Some(value) = object.get(key) else { continue };
        if key == "format" && !value.as_str().is_some_and(|format| FORMATS.contains(&format)) {
            continue;
        }
        if key == "enum" && field.get("type").and_then(Value::as_str) != Some("string") {
            // Đặc tả chỉ cho lựa chọn trên chuỗi.
            return None;
        }
        if key == "enum" {
            // `Option<Enum>` có `null` trong danh sách: form không chọn được "không có".
            let choices: Vec<Value> =
                value.as_array()?.iter().filter(|choice| !choice.is_null()).cloned().collect();
            field.insert(key.to_owned(), Value::Array(choices));
            continue;
        }
        field.insert(key.to_owned(), value.clone());
    }
    Some(Value::Object(field))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": {"type": "string", "description": "Title.", "maxLength": 200},
                "email": {"type": ["string", "null"], "format": "email"},
                "id": {"type": "string", "format": "uuid"},
                "tags": {"type": "array", "items": {"type": "string"}},
                "kind": {"type": ["string", "null"], "enum": ["a", "b", null]}
            }
        })
    }

    #[test]
    fn form_chi_co_truong_phang_va_tu_khoa_duoc_phep() {
        let asked = Elicitation::new(&["title", "email", "id", "kind"], "Tell me.", &input());
        assert!(asked.problem().is_none());
        let properties = &asked.schema()["properties"];
        assert_eq!(
            properties["title"],
            json!({"type": "string", "description": "Title.", "maxLength": 200})
        );
        assert_eq!(properties["email"], json!({"type": "string", "format": "email"}));
        // `uuid` không phải định dạng form: bỏ, còn chuỗi thường.
        assert_eq!(properties["id"], json!({"type": "string"}));
        assert_eq!(properties["kind"], json!({"type": "string", "enum": ["a", "b"]}));
        assert_eq!(asked.schema()["required"], json!(["title", "email", "id", "kind"]));
    }

    #[test]
    fn khong_hoi_bi_mat_hay_lua_chon_khong_phai_chuoi() {
        let input = json!({"type": "object", "properties": {
            "new_password": {"type": "string"},
            "code": {"type": "string", "format": "password"},
            "level": {"type": "integer", "enum": [1, 2]},
            "shipping_note": {"type": "string"}
        }});
        assert!(Elicitation::new(&["shipping_note"], "x", &input).problem().is_none());
        for field in [&["new_password"][..], &["code"], &["level"]] {
            assert!(Elicitation::new(field, "x", &input).problem().is_some(), "{field:?}");
        }
    }

    #[test]
    fn ten_bi_mat_nhan_ca_camel_case_va_gach_noi() {
        for name in [
            "new_password",
            "newPassword",
            "NewPassword",
            "apiKey",
            "api_key",
            "api-key",
            "apikey",
            "cardNumber",
            "card_cvv",
            "PIN",
            "accessToken",
            "client_secret",
            "APIToken",
            "APISecret",
            "PINCode",
            "CVVCode",
            "cvv2",
            "pin1",
            "otp",
            "otpCode",
            "cvc",
            "private_key",
            "privateKey",
        ] {
            assert!(sensitive_name(name), "{name}");
        }
        for name in [
            "shipping_note",
            "shippingNote",
            "discard",
            "title",
            "opinion",
            "keyword",
            "HTMLTitle",
            "line2",
        ] {
            assert!(!sensitive_name(name), "{name}");
        }
    }

    #[test]
    fn truong_long_hay_khong_co_thi_bao_loi() {
        assert!(Elicitation::new(&["tags"], "x", &input()).problem().is_some());
        assert!(Elicitation::new(&["nope"], "x", &input()).problem().is_some());
        assert!(Elicitation::new(&[], "x", &input()).problem().is_some());
    }

    #[test]
    fn truong_thieu_la_vang_hay_null() {
        let asked = Elicitation::new(&["title", "email"], "x", &input());
        assert_eq!(asked.missing(&json!({"email": null})), ["title", "email"]);
        assert_eq!(asked.missing(&json!({"title": "A", "email": "a@b.c"})), Vec::<&str>::new());
        assert_eq!(asked.missing(&Value::Null), ["title", "email"]);
    }
}
