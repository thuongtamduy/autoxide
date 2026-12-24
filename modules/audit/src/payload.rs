//! Phần payload của event mà dòng audit lưu: che bí mật, băm trường event khai `hashed`, tách trước / sau / phần còn lại,
//! ghi thêm đường vào khách của người làm.

use autoxide_kernel::event::{Actor, Delivered};
use serde_json::Value;

/// Tiền tố của giá trị đã băm trong dòng audit.
pub(crate) const HASH_PREFIX: &str = "hmac:";

/// Giá trị `access.via` của dòng ghi một lời gọi qua MCP.
pub(crate) const VIA_MCP: &str = "mcp";

/// Giá trị thay cho một trường mang bí mật (xem [`is_secret_field`]).
pub(crate) const REDACTED: &str = "[redacted]";

/// Từ trong tên trường cho thấy trường mang bí mật: mật khẩu, khoá, token, mã một lần. Module không bao giờ nên đưa
/// bí mật vào payload event; lỡ đưa thì audit log — nơi giữ lâu nhất, nhiều người đọc nhất — vẫn không giữ nó.
const SECRET_WORDS: [&str; 15] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "otp",
    "pin",
    "cvv",
    "cvc",
    "credential",
    "credentials",
    "cookie",
    "authorization",
    "totp",
];

/// Cặp từ liền nhau cho thấy bí mật (một từ riêng lẻ thì không: `key`, `number`, `code` thường vô hại).
const SECRET_PAIRS: [(&str, &str); 9] = [
    ("api", "key"),
    ("private", "key"),
    ("access", "key"),
    ("signing", "key"),
    ("secret", "key"),
    ("encryption", "key"),
    ("recovery", "code"),
    ("recovery", "codes"),
    ("card", "number"),
];

/// Từ cuối cho thấy trường chỉ nói VỀ bí mật (id, thời điểm, đếm, tên, gợi ý), không chứa nó: `token_id`,
/// `password_changed_at`, `api_key_name`.
const ABOUT_WORDS: [&str; 12] = [
    "id", "ids", "at", "count", "changed", "kind", "type", "name", "expires", "hint", "set",
    "enabled",
];

/// Các từ của một tên trường, chữ thường: tách ở `_`, `-`, `.`, khoảng trắng và chỗ chữ thường → chữ hoa
/// (`clientSecret` → `client`, `secret`).
fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for character in name.chars() {
        if !character.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous_lower = false;
            continue;
        }
        if character.is_uppercase() && previous_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = character.is_lowercase() || character.is_ascii_digit();
        current.extend(character.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Trường `name` mang bí mật: có một từ ở [`SECRET_WORDS`] hay một cặp ở [`SECRET_PAIRS`], và từ cuối không phải
/// [`ABOUT_WORDS`].
fn is_secret_field(name: &str) -> bool {
    let words = words(name);
    if words.last().is_some_and(|last| ABOUT_WORDS.contains(&last.as_str())) {
        return false;
    }
    words.iter().any(|word| SECRET_WORDS.contains(&word.as_str()))
        || words.windows(2).any(|pair| SECRET_PAIRS.contains(&(pair[0].as_str(), pair[1].as_str())))
}

/// Thay giá trị của mọi trường mang bí mật (ở mọi độ sâu) bằng [`REDACTED`]; giá trị `null` / `true` / `false` giữ
/// nguyên (chỉ là cờ "có / không", không phải bí mật).
fn redact_secrets(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields.iter_mut() {
                if is_secret_field(name) && !matches!(field, Value::Null | Value::Bool(_)) {
                    *field = Value::String(REDACTED.to_owned());
                } else {
                    redact_secrets(field);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_secrets),
        _ => {}
    }
}

/// Payload sẽ lưu: trường mang bí mật thay bằng [`REDACTED`]; trường event khai `EventInfo::hashed` (`hashed`: đường chấm
/// trong payload, vd email của người được mời — người không có tài khoản, không xoá được theo `subject`) thay bằng
/// `hmac:<hex>`, HMAC-SHA256 bằng khoá băm của khách `key` ([`HASH_KEY`](crate::recorder::HASH_KEY); bộ ghi luôn có khoá khi có trường cần băm —
/// `None` chỉ ở lời gọi không băm gì, và khi đó giá trị bị bỏ hẳn chứ không để nguyên). Bên nhận khác (webhook) vẫn
/// nhận giá trị đầy đủ.
pub(crate) fn redacted(event: &Delivered, hashed: &[&str], key: Option<&[u8; 32]>) -> Value {
    let mut payload = event.payload.clone();
    redact_secrets(&mut payload);
    let paths = hashed.iter().map(|path| path.split('.').collect::<Vec<_>>());
    for path in paths {
        let Some(value) = path.iter().try_fold(&mut payload, |value, field| value.get_mut(*field))
        else {
            continue;
        };
        // Chuỗi (email, số điện thoại…): băm bản đã chuẩn hoá; giá trị khác (số, đối tượng): băm văn bản JSON của nó —
        // không bao giờ để nguyên trường đã khai cần băm.
        let text = match &*value {
            Value::Null => continue,
            Value::String(text) => text.trim().to_lowercase(),
            other => other.to_string(),
        };
        *value = match key {
            Some(key) => Value::String(keyed_hash(key, &text)),
            None => Value::String(REDACTED.to_owned()),
        };
    }
    payload
}

/// Giá trị đã băm của `text` bằng khoá băm của khách `key`: `hmac:<hex>`.
pub(crate) fn keyed_hash(key: &[u8; 32], text: &str) -> String {
    use autoxide_kernel::unstable::provider::{hex, hmac_sha256};
    format!("{HASH_PREFIX}{}", hex(&hmac_sha256(key, text.as_bytes())))
}

/// Người làm vào khách qua uỷ quyền, quyền hỗ trợ, hay gọi qua MCP: ghi `access` vào `details` — phần đã nằm trong chuỗi
/// băm, không đổi cách băm của dòng cũ. `via: "mcp"` là kênh của lời gọi; `actor_kind` vẫn nói về credential.
pub(crate) fn with_access(details: Option<String>, actor: &Actor) -> Option<String> {
    let mut access = serde_json::Map::new();
    if let Some(id) = actor.access.id() {
        access.insert("id".to_owned(), Value::String(id.to_string()));
    }
    if actor.via_mcp {
        access.insert("via".to_owned(), Value::from(VIA_MCP));
    }
    if access.is_empty() {
        return details;
    }
    access.insert("kind".to_owned(), Value::from(actor.access.as_str()));
    let mut fields = match details.as_deref().map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Object(fields))) => fields,
        Some(Ok(other)) => {
            let mut fields = serde_json::Map::new();
            fields.insert("value".to_owned(), other);
            fields
        }
        _ => serde_json::Map::new(),
    };
    fields.insert("access".to_owned(), Value::Object(access));
    Some(Value::Object(fields).to_string())
}

/// Tách payload thành (trước, sau, phần còn lại), mỗi phần dạng JSON chữ.
pub(crate) fn split(payload: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let Value::Object(fields) = payload else {
        return (None, None, Some(payload.to_string()));
    };
    let mut rest = fields.clone();
    let before = rest.remove("before").map(|value| value.to_string());
    let after = rest.remove("after").map(|value| value.to_string());
    let details = (!rest.is_empty()).then(|| Value::Object(rest).to_string());
    (before, after, details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tach_truoc_sau_va_phan_con_lai() {
        let (before, after, details) =
            split(&json!({"before": {"name": "a"}, "after": {"name": "b"}, "reason": "typo"}));

        assert_eq!(before.as_deref(), Some(r#"{"name":"a"}"#));
        assert_eq!(after.as_deref(), Some(r#"{"name":"b"}"#));
        assert_eq!(details.as_deref(), Some(r#"{"reason":"typo"}"#));
        assert_eq!(split(&json!({})), (None, None, None));
        assert_eq!(split(&json!([1, 2])), (None, None, Some("[1,2]".to_owned())));
    }

    /// Lời gọi qua MCP để lại dấu trong `access`, cả khi có đường vào riêng; `actor_kind` không đổi.
    #[test]
    fn access_ghi_kenh_mcp() {
        let access = |actor: &Actor, details: Option<&str>| {
            with_access(details.map(str::to_owned), actor)
                .map(|text| serde_json::from_str::<Value>(&text).unwrap())
        };
        let mut actor = Actor::user(uuid::Uuid::from_u128(1));
        assert_eq!(access(&actor, None), None);
        actor.via_mcp = true;
        assert_eq!(actor.kind(), "user");
        let direct = json!({"kind": "direct", "via": "mcp"});
        assert_eq!(access(&actor, None), Some(json!({"access": direct})));
        assert_eq!(
            access(&actor, Some(r#"{"reason":"typo"}"#)),
            Some(json!({"reason": "typo", "access": direct}))
        );
        let grant = uuid::Uuid::from_u128(2);
        actor.access = autoxide_kernel::access::AccessPath::OAuthGrant(grant);
        let through = json!({"kind": "oauth_grant", "id": grant, "via": "mcp"});
        assert_eq!(access(&actor, None), Some(json!({"access": through})));
        actor.via_mcp = false;
        assert_eq!(
            access(&actor, None),
            Some(json!({"access": {"kind": "oauth_grant", "id": grant}}))
        );
    }

    #[test]
    fn che_truong_mang_bi_mat_o_moi_do_sau() {
        let mut payload = json!({
            "after": {
                "name": "Ada",
                "password": "hunter2",
                "client_secret": "s3cr3t",
                "secret_changed": true,
                "api_key_id": "0190",
                "token_id": "0191",
                "items": [{"refresh_token": "rt", "note": "ok"}],
                "smtp": {"Password": "p", "pin_code": "1234", "port": 25},
                "otp": null,
                "clientSecret": "c",
                "accessToken": "a",
                "password_hash": "h",
                "recovery_codes": ["x", "y"],
                "private-key": "k",
                "password_changed_at": "2026-12-09T00:00:00Z",
                "keyboard": "qwerty",
                "postcode": "70000"
            }
        });
        redact_secrets(&mut payload);
        let after = &payload["after"];
        assert_eq!(after["name"], "Ada");
        assert_eq!(after["password"], REDACTED);
        assert_eq!(after["client_secret"], REDACTED);
        assert_eq!(after["secret_changed"], true);
        assert_eq!(after["api_key_id"], "0190");
        assert_eq!(after["token_id"], "0191");
        assert_eq!(after["items"][0]["refresh_token"], REDACTED);
        assert_eq!(after["items"][0]["note"], "ok");
        assert_eq!(after["smtp"]["Password"], REDACTED);
        assert_eq!(after["smtp"]["pin_code"], REDACTED);
        assert_eq!(after["smtp"]["port"], 25);
        assert_eq!(after["otp"], Value::Null);
        for field in
            ["clientSecret", "accessToken", "password_hash", "recovery_codes", "private-key"]
        {
            assert_eq!(after[field], REDACTED, "{field}");
        }
        for (field, kept) in [
            ("password_changed_at", json!("2026-12-09T00:00:00Z")),
            ("keyboard", json!("qwerty")),
            ("postcode", json!("70000")),
        ] {
            assert_eq!(after[field], kept, "{field}");
        }
    }
}
