// Kiểm trên `docs/openapi.json` (file sinh, cả kernel lẫn mọi module): mọi trường của thân request mang tên kiểu bí
// mật (`mcp::sensitive_name`: password, token, secret, API key…) phải khai `writeOnly` (`#[schema(write_only)]`) hay
// `format: password`. Lưới tên trong `details` đã che trường đã khai dưới tên đó; khai rõ thì client, SDK và người
// đọc tài liệu cũng biết đó là bí mật, và trường đổi tên sau này (khỏi danh sách tên) vẫn bị che.
//
// Không bắt được bí mật mang tên thường (`headers`, `value`, `auth`): những chỗ đó gắn `write_only` bằng tay khi rà.
// Ngoại lệ ở [`ALLOWED`], mỗi dòng có lý do. Dòng không còn khớp chỉ bị bỏ qua (phiên khác sửa module đó không phải
// sửa file này cùng lúc).

use std::collections::BTreeSet;

use serde_json::Value;

// `Schema.field` được miễn, kèm lý do.
const ALLOWED: &[(&str, &str)] = &[
    // Tên có chữ `token` nhưng là tên kiểu / phương thức theo RFC (OAuth 2.0, RFC 7591 / 8693), không phải bí mật.
    ("OAuthClientRegistration.token_endpoint_auth_method", "tên phương thức xác thực"),
    ("OAuthTokenRequest.requested_token_type", "URI kiểu token"),
    ("OAuthTokenRequest.subject_token_type", "URI kiểu token"),
    // Câu trả lời WebAuthn của authenticator: ký trên thử thách dùng một lần của chính lần đó, không dùng lại được.
    ("AddPasskeyRequest.credential", "câu trả lời WebAuthn ký một lần"),
    ("PasskeyLoginRequest.credential", "câu trả lời WebAuthn ký một lần"),
];

// Trường của module `auth` chưa khai `write_only` (phiên khác đang sửa module đó; lưới tên trong `details` vẫn che
// chúng). Chỉ giảm: gắn `write_only` (hay miễn có lý do ở [`ALLOWED`]) rồi xoá dòng.
const AUTH_PENDING: &[&str] = &[
    "AcceptInvitationRequest.form_token",
    "AcceptInvitationRequest.password",
    "AcceptInvitationRequest.token",
    "CallbackRequest.browser_secret",
    "ChangeEmailRequest.current_password",
    "ChangeEmailRequest.reauth_token",
    "ChangePasswordRequest.current_password",
    "ChangePasswordRequest.new_password",
    "CreateApiKeyRequest.current_password",
    "CreateApiKeyRequest.passkey_credential",
    "CreateApiKeyRequest.reauth_token",
    "CreateServiceAccountKeyRequest.current_password",
    "CreateServiceAccountKeyRequest.passkey_credential",
    "CreateServiceAccountKeyRequest.reauth_token",
    "DeleteAccountRequest.current_password",
    "DeleteAccountRequest.reauth_token",
    "EmailChangeReport.token",
    "LinkStartRequest.current_password",
    "LinkStartRequest.reauth_token",
    "LoginLinkConfirmation.device_secret",
    "LoginLinkConfirmation.token",
    "LoginLinkRequest.form_token",
    "LoginMfaRequest.mfa_token",
    "LoginRequest.password",
    "OAuthDecision.reauth_token",
    "OAuthRevokeRequest.token",
    "OAuthTokenRequest.actor_token",
    "OAuthTokenRequest.refresh_token",
    "OAuthTokenRequest.subject_token",
    "ProviderPatch.client_secret",
    "ProviderRequest.client_secret",
    "ReauthRequest.passkey_credential",
    "ReauthRequest.password",
    "RefreshRequest.refresh_token",
    "RegisterRequest.form_token",
    "ResetConfirmation.password",
    "ResetConfirmation.token",
    "ResetRequest.form_token",
    "RotateApiKeyRequest.current_password",
    "RotateApiKeyRequest.passkey_credential",
    "RotateApiKeyRequest.reauth_token",
    "VerificationConfirmation.token",
];

fn is_boolean(schema: &Value) -> bool {
    match schema.get("type") {
        Some(Value::String(kind)) => kind == "boolean",
        Some(Value::Array(kinds)) => {
            kinds.iter().any(|kind| kind == "boolean")
                && kinds.iter().all(|kind| kind == "boolean" || kind == "null")
        }
        _ => false,
    }
}

// Cùng luật với `details::collect`: `#[schema(write_only)]` trên một map utoipa ghi vào `additionalProperties`.
fn marked(schema: &Value) -> bool {
    schema.get("writeOnly").and_then(Value::as_bool) == Some(true)
        || schema.get("format").and_then(Value::as_str) == Some("password")
        || schema.pointer("/additionalProperties/writeOnly").and_then(Value::as_bool) == Some(true)
}

// Đi qua schema `schema` (nhãn `label`: tên schema, hay `Cha.truong` với object inline): mọi thuộc tính, qua `$ref`
// (mỗi schema một lần), `allOf` / `oneOf` / `anyOf`, `items`, `additionalProperties`, object lồng inline.
fn walk(
    document: &Value,
    schema: &Value,
    label: &str,
    seen: &mut BTreeSet<String>,
    found: &mut Vec<String>,
) {
    if let Some(name) = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|path| path.strip_prefix("#/components/schemas/"))
    {
        if seen.insert(name.to_owned())
            && let Some(target) = document.pointer(&format!("/components/schemas/{name}"))
        {
            walk(document, target, name, seen, found);
        }
        return;
    }
    for key in ["allOf", "oneOf", "anyOf"] {
        for part in schema.get(key).and_then(Value::as_array).into_iter().flatten() {
            walk(document, part, label, seen, found);
        }
    }
    for key in ["items", "additionalProperties"] {
        if let Some(inner) = schema.get(key).filter(|inner| inner.is_object()) {
            walk(document, inner, label, seen, found);
        }
    }
    for (field, property) in
        schema.get("properties").and_then(Value::as_object).into_iter().flatten()
    {
        if crate::mcp::sensitive_name(field) && !is_boolean(property) && !marked(property) {
            found.push(format!("{label}.{field}"));
        }
        walk(document, property, &format!("{label}.{field}"), seen, found);
    }
}

// `Schema.field` vi phạm trong tài liệu `document` (thuộc tính của object inline: `Schema.cha.field`).
fn unmarked(document: &Value) -> Vec<String> {
    let (mut seen, mut found) = (BTreeSet::new(), Vec::new());
    for item in
        document.get("paths").and_then(Value::as_object).into_iter().flatten().map(|(_, item)| item)
    {
        for operation in item.as_object().into_iter().flatten().map(|(_, operation)| operation) {
            let content = operation.pointer("/requestBody/content").and_then(Value::as_object);
            for media in content.into_iter().flatten().map(|(_, media)| media) {
                if let Some(schema) = media.get("schema") {
                    walk(document, schema, "body", &mut seen, &mut found);
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

#[test]
fn truong_ten_bi_mat_cua_than_request_khai_write_only() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/openapi.json");
    let document: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let missing: Vec<String> = unmarked(&document)
        .into_iter()
        .filter(|found| !ALLOWED.iter().any(|(allowed, _)| allowed == found))
        .filter(|found| !AUTH_PENDING.contains(&found.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "trường thân request mang tên kiểu bí mật mà không khai `#[schema(write_only)]` (hay `format = Password`): \
         {missing:?} — gắn `write_only` (giá trị bị che trong chi tiết yêu cầu duyệt), hay ghi miễn có lý do ở \
         crates/kernel/src/ops/approvals/secret_fields.rs"
    );
}

#[test]
fn bat_truong_chua_khai_bo_qua_co_va_truong_da_khai() {
    let document = serde_json::json!({
        "paths": {"/x": {"post": {"requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Body"}}}}}}},
        "components": {"schemas": {
            "Body": {"properties": {
                "api_key": {"type": "string"},
                "password": {"type": "string", "writeOnly": true},
                "pin_code": {"type": "string", "format": "password"},
                "has_password": {"type": ["boolean", "null"]},
                "inner": {"type": "array", "items": {"$ref": "#/components/schemas/Inner"}},
            }},
            "Inner": {"properties": {
                "client_secret": {"type": "string"},
                "nested": {"type": "object", "properties": {"jwt": {"type": "string"}}},
            }},
            "Response": {"properties": {"token": {"type": "string"}}},
        }},
    });
    assert_eq!(unmarked(&document), ["Body.api_key", "Inner.client_secret", "Inner.nested.jwt"]);
}

// Chi tiết yêu cầu duyệt của thân `body` theo schema thật `name` trong `docs/openapi.json`.
fn details_of(document: &Value, name: &str, body: &Value) -> String {
    let reference = serde_json::json!({"$ref": format!("#/components/schemas/{name}")});
    let schema = super::details::BodySchema::of(document, &reference);
    let details = super::details::build(&schema, None, None, body.to_string().as_bytes()).unwrap();
    serde_json::to_string(&details).unwrap()
}

#[test]
fn bi_mat_cua_tung_module_bi_che_theo_schema_that() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/openapi.json");
    let document: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let url = "https://hooks.example/a";
    // (schema, thân, bí mật phải che, giá trị phải còn thấy)
    let cases = [
        // webhooks: header thêm mang token của bên nhận — giữ tên header, che giá trị.
        (
            "CreateEndpointRequest",
            serde_json::json!({"url": url, "events": ["*"], "headers": {"Authorization": "Bearer recv-t0k"}}),
            "recv-t0k",
            "Authorization",
        ),
        (
            "UpdateEndpointRequest",
            serde_json::json!({"url": url, "headers": {"X-Api-Key": "recv-k3y"}}),
            "recv-k3y",
            "X-Api-Key",
        ),
        // notifications: token đẩy FCM / APNs, bí mật xác thực của đăng ký đẩy trình duyệt (lồng trong `keys`).
        (
            "NotificationDeviceTokenRequest",
            serde_json::json!({"platform": "ios", "token": "apns-t0k", "app_id": "app.example"}),
            "apns-t0k",
            "app.example",
        ),
        (
            "NotificationPushSubscriptionRequest",
            serde_json::json!({"endpoint": url, "keys": {"p256dh": "pub-k3y", "auth": "auth-s3cr3t"}}),
            "auth-s3cr3t",
            "pub-k3y",
        ),
        // kernel: giá trị cài đặt của khách (mật khẩu SMTP của `mail.connection.smtp.password`…).
        ("TenantSettingValue", serde_json::json!({"value": "smtp-pa55"}), "smtp-pa55", "value"),
    ];
    for (name, body, secret, visible) in cases {
        assert!(
            document.pointer(&format!("/components/schemas/{name}")).is_some(),
            "thiếu schema {name}"
        );
        let text = details_of(&document, name, &body);
        assert!(!text.contains(secret), "{name}: {secret} lộ: {text}");
        assert!(text.contains(visible), "{name}: {visible} phải còn thấy: {text}");
        assert!(text.contains("•••"), "{name}: {text}");
    }
}
