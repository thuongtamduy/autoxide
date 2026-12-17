//! Độ phủ phân quyền, chạy trên chương trình có mọi module:
//!
//! - mọi operation không `x-public`: gọi không token → 401;
//! - operation có `x-permissions` khác rỗng: gọi bằng tài khoản không có permission nào → 403
//!   `permission_denied` (hay 404 khi operation khai `x-hides-existence`);
//! - operation `x-permissions: []` (chỉ cần đăng nhập): tài khoản đó gọi được, không 401 / 403;
//! - mọi permission khai trong tài liệu có module khai thật;
//! - tool MCP: mọi tool đòi permission; tool `read_only` chỉ đòi permission mức `read` hay
//!   `sensitive_data` (xem, không đổi gì).
//!
//! Request mẫu sinh từ tài liệu: tham số đường dẫn, query và header bắt buộc, thân tối thiểu theo
//! schema — để lỗi kiểm dữ liệu (422, 428) không che bước kiểm quyền. Danh sách được gửi thêm `limit=0`
//! (sai): kiểm quyền phải đi trước kiểm tham số trang.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::{Permission, Risk};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Map, Value, json};

// Danh sách còn đọc tham số trang TRƯỚC khi kiểm quyền (người không quyền gửi `limit=0` nhận 422 thay vì 403). Rỗng từ
// khi lớp kiểm permission chung của kernel chạy trước mọi extractor; không được thêm dòng.
const PAGE_BEFORE_PERMISSION: &[&str] = &[];

const SAMPLE_ID: &str = "0193e3a4-7b1c-7f00-9a51-6f2b8c0d4e11";

pub(super) fn resolve<'a>(document: &'a Value, value: &'a Value) -> &'a Value {
    match value.get("$ref").and_then(Value::as_str) {
        Some(reference) => document.pointer(reference.trim_start_matches('#')).unwrap_or(value),
        None => value,
    }
}

/// Giá trị tối thiểu hợp lệ theo schema (chỉ trường bắt buộc).
pub(super) fn sample(document: &Value, schema: &Value, depth: usize) -> Value {
    let schema = resolve(document, schema);
    if depth > 8 {
        return Value::Null;
    }
    if let Some(parts) = schema.get("allOf").and_then(Value::as_array) {
        let mut merged = Map::new();
        for part in parts {
            if let Value::Object(fields) = sample(document, part, depth + 1) {
                merged.extend(fields);
            }
        }
        if let Value::Object(own) = sample_object(document, schema, depth) {
            merged.extend(own);
        }
        return Value::Object(merged);
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(parts) = schema.get(key).and_then(Value::as_array)
            && let Some(part) = parts.iter().find(|part| part.get("type") != Some(&json!("null")))
        {
            return sample(document, part, depth + 1);
        }
    }
    if let Some(value) = schema.get("const") {
        return value.clone();
    }
    // Ví dụ trong schema là giá trị hợp lệ (vd `Money.amount` phải là chuỗi số).
    if let Some(value) = schema.get("example").or_else(|| {
        schema.get("examples").and_then(Value::as_array).and_then(|values| values.first())
    }) {
        return value.clone();
    }
    if let Some(first) =
        schema.get("enum").and_then(Value::as_array).and_then(|values| values.first())
    {
        return first.clone();
    }
    let kind = match schema.get("type") {
        Some(Value::String(kind)) => kind.as_str(),
        Some(Value::Array(kinds)) => {
            kinds.iter().filter_map(Value::as_str).find(|kind| *kind != "null").unwrap_or("null")
        }
        _ if schema.get("properties").is_some() => "object",
        _ => "null",
    };
    match kind {
        "string" => {
            let format = schema.get("format").and_then(Value::as_str).unwrap_or_default();
            let min = schema.get("minLength").and_then(Value::as_u64).unwrap_or(1).max(1);
            match format {
                "uuid" => json!(SAMPLE_ID),
                "date-time" => json!("2030-01-01T00:00:00Z"),
                "date" => json!("2030-01-01"),
                "email" => json!("someone@example.com"),
                "uri" => json!("https://example.com/"),
                _ => json!("x".repeat(usize::try_from(min).unwrap_or(1))),
            }
        }
        "integer" | "number" => {
            json!(
                schema.get("minimum").and_then(Value::as_f64).map_or(1, |min| min.max(1.0) as i64)
            )
        }
        "boolean" => json!(false),
        "array" => {
            let count = schema.get("minItems").and_then(Value::as_u64).unwrap_or(0);
            let item =
                schema.get("items").map_or(Value::Null, |items| sample(document, items, depth + 1));
            Value::Array((0..count).map(|_| item.clone()).collect())
        }
        "object" => sample_object(document, schema, depth),
        _ => Value::Null,
    }
}

fn sample_object(document: &Value, schema: &Value, depth: usize) -> Value {
    let mut out = Map::new();
    let properties = schema.get("properties").and_then(Value::as_object);
    for name in schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let value = properties
            .and_then(|properties| properties.get(name))
            .map_or(json!("x"), |field| sample(document, field, depth + 1));
        out.insert(name.to_owned(), value);
    }
    Value::Object(out)
}

fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Một request mẫu cho operation.
#[derive(Clone)]
pub(super) struct Probe {
    pub(super) method: Method,
    pub(super) uri: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Option<(String, Vec<u8>)>,
}

pub(super) fn probe(document: &Value, method: &str, path: &str, operation: &Value) -> Probe {
    let mut uri = path.to_owned();
    let mut query = Vec::new();
    let mut headers = Vec::new();
    for parameter in operation.get("parameters").and_then(Value::as_array).into_iter().flatten() {
        let parameter = resolve(document, parameter);
        let name = parameter.get("name").and_then(Value::as_str).unwrap_or_default();
        let value =
            parameter.get("schema").map_or(json!("x"), |schema| sample(document, schema, 0));
        match parameter.get("in").and_then(Value::as_str) {
            Some("path") => uri = uri.replace(&format!("{{{name}}}"), &as_text(&value)),
            Some("query") if parameter.get("required") == Some(&json!(true)) => {
                query.push(format!("{name}={}", as_text(&value)));
            }
            Some("header") if parameter.get("required") == Some(&json!(true)) => {
                let value = if name.eq_ignore_ascii_case("if-match") {
                    "*".to_owned()
                } else if name.eq_ignore_ascii_case("idempotency-key") {
                    // Key mới cho mỗi lần dò: dùng chung ví dụ của tài liệu thì lần sau là "key đã dùng" (422).
                    uuid::Uuid::new_v4().to_string()
                } else {
                    as_text(&value)
                };
                headers.push((name.to_owned(), value));
            }
            _ => {}
        }
    }
    // Danh sách (có tham số `cursor`): thêm `limit=0` (sai) — người không có quyền phải nhận 403 trước, không
    // phải 422 của tham số trang (kiểm quyền trước khi đọc tham số).
    let is_list = operation.get("parameters").and_then(Value::as_array).into_iter().flatten().any(
        |parameter| {
            let parameter = resolve(document, parameter);
            parameter.get("name") == Some(&json!("cursor"))
                && parameter.get("in") == Some(&json!("query"))
        },
    );
    let endpoint = format!("{} {path}", method.to_uppercase());
    if is_list && !PAGE_BEFORE_PERMISSION.contains(&endpoint.as_str()) {
        query.push("limit=0".to_owned());
    }
    if !query.is_empty() {
        uri = format!("{uri}?{}", query.join("&"));
    }
    let body =
        operation.pointer("/requestBody/content").and_then(Value::as_object).and_then(|content| {
            let (media, entry) = content.iter().next()?;
            Some(if media.ends_with("json") {
                let value =
                    entry.get("schema").map_or(json!({}), |schema| sample(document, schema, 0));
                (media.clone(), value.to_string().into_bytes())
            } else {
                (media.clone(), b"x".to_vec())
            })
        });
    Probe { method: Method::from_name(&method.to_uppercase()).unwrap(), uri, headers, body }
}

pub(super) async fn send(app: &TestApp, probe: &Probe, token: Option<&str>) -> (u16, Value) {
    let mut request = app.request(probe.method.clone(), &probe.uri).unchecked();
    if let Some(token) = token {
        request = request.token(token);
    }
    for (name, value) in &probe.headers {
        request = request.header(name, value);
    }
    if let Some((media, bytes)) = &probe.body {
        request = request.header("content-type", media).bytes(bytes.clone());
    }
    let answer = request.send().await.unwrap();
    (answer.status_code().as_u16(), answer.json())
}

/// Access token của một tài khoản mới, không quản trị, không role nào.
async fn nobody(app: &TestApp) -> String {
    let password = "correct horse battery staple";
    let account = NewAccount::new("nobody@example.com".to_owned(), "Nobody".to_owned())
        .password(Some(password.to_owned()));
    app.api::<dyn Accounts>()
        .unwrap()
        .create(&TenantContext::default_on(app.database().clone()), account)
        .await
        .unwrap();
    sign_in(app).await
}

/// Đăng nhập lại tài khoản của [`nobody`]: endpoint đăng xuất mọi phiên kết thúc phiên đang dùng
/// ngay, các endpoint sau cần phiên mới.
async fn sign_in(app: &TestApp) -> String {
    let login = app
        .post("/api/v1/auth/login")
        .json(json!({"email": "nobody@example.com", "password": "correct horse battery staple"}))
        .send()
        .await
        .unwrap();
    login.json()["data"]["access_token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn moi_endpoint_khong_cong_khai_tra_401_va_403() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-access-{}", uuid::Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let mut token = nobody(&app).await;
        let document = serde_json::to_value(app.openapi()).unwrap();
        let known: Vec<String> =
            app.modules().permissions().iter().map(|permission| permission.name().to_owned()).collect();

        let mut failures = Vec::new();
        let mut checked = 0;
        for (path, item) in document["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                if !matches!(method.as_str(), "get" | "post" | "put" | "patch" | "delete") {
                    continue;
                }
                let endpoint = format!("{} {path}", method.to_uppercase());
                if operation.get("x-public") == Some(&json!(true)) {
                    continue;
                }
                let Some(permissions) = operation.get("x-permissions").and_then(Value::as_array) else {
                    failures.push(format!("{endpoint}: declares neither x-public nor x-permissions"));
                    continue;
                };
                for name in permissions.iter().filter_map(Value::as_str) {
                    if !known.iter().any(|known| known == name) {
                        failures.push(format!("{endpoint}: `{name}` is not a permission any module declares"));
                    }
                }
                checked += 1;
                let probe = probe(&document, method, path, operation);
                let (status, _) = send(&app, &probe, None).await;
                if status != 401 {
                    failures.push(format!("{endpoint}: without a token answered {status}, not 401"));
                }
                let (mut status, mut body) = send(&app, &probe, Some(&token)).await;
                if body["code"] == "auth.session_ended" {
                    token = sign_in(&app).await;
                    (status, body) = send(&app, &probe, Some(&token)).await;
                }
                let hides = operation.get("x-hides-existence") == Some(&json!(true));
                if permissions.is_empty() {
                    if status == 401 || (status == 403 && body["code"] == "permission_denied") {
                        failures.push(format!("{endpoint}: a signed-in caller was refused ({status} {})", body["code"]));
                    }
                } else if !(status == 403 && body["code"] == "permission_denied" || hides && status == 404) {
                    failures.push(format!(
                        "{endpoint}: a caller without permissions answered {status} {}, not 403 permission_denied",
                        body["code"]
                    ));
                }
            }
        }

        // `PAGE_BEFORE_PERMISSION` chỉ co lại: mục đã sửa (trả 403 với `limit=0`) hay không khớp operation nào thì
        // đỏ, buộc xoá dòng; mục còn đúng là "chưa sửa" thì vẫn trả 422.
        for entry in PAGE_BEFORE_PERMISSION {
            let Some((method, path)) = entry.split_once(' ') else {
                failures.push(format!("PAGE_BEFORE_PERMISSION `{entry}`: write `<METHOD> <path>`"));
                continue;
            };
            let method = method.to_lowercase();
            let Some(operation) = document["paths"].get(path).and_then(|item| item.get(&method)) else {
                failures.push(format!("PAGE_BEFORE_PERMISSION `{entry}` matches no operation: remove this line"));
                continue;
            };
            let mut probe = probe(&document, &method, path, operation);
            let separator = if probe.uri.contains('?') { '&' } else { '?' };
            probe.uri = format!("{}{separator}limit=0", probe.uri);
            let (mut status, mut body) = send(&app, &probe, Some(&token)).await;
            if body["code"] == "auth.session_ended" {
                token = sign_in(&app).await;
                (status, body) = send(&app, &probe, Some(&token)).await;
            }
            if status == 403 && body["code"] == "permission_denied" {
                failures.push(format!(
                    "PAGE_BEFORE_PERMISSION `{entry}` now checks the permission first: remove this line"
                ));
            } else if status != 422 {
                failures.push(format!(
                    "PAGE_BEFORE_PERMISSION `{entry}`: expected 422 for `limit=0` without permissions, got {status} {}",
                    body["code"]
                ));
            }
        }

        // Tool MCP: mỗi tool đòi permission hay khai `for_any_signed_in`; tool chỉ đọc gọi được bằng
        // ít nhất một permission mức xem (`read` / `sensitive_data`). Ngoại lệ có lý do:
        // `kernel.list_domains` — tên miền riêng chỉ có một permission
        // `kernel.domains.manage`, xem là một phần của quản lý; `auth.list_invitations` —
        // lời mời chỉ có một permission `auth.invitations.manage`;
        // `webhooks.list_deliveries` — lần giao chứa dữ liệu event gửi ra ngoài, chỉ người quản lý
        // webhook xem (`webhooks.manage`, như REST); `kernel.get_relocation_request` — yêu cầu tách / gộp của khách
        // chỉ có một permission `kernel.relocations.request`, người gửi yêu cầu đọc lại nó (như REST).
        const READ_ONLY_EXCEPTIONS: [&str; 4] = [
            "kernel.list_domains",
            "auth.list_invitations",
            "webhooks.list_deliveries",
            "kernel.get_relocation_request",
        ];
        for tool in app.modules().tools().unwrap() {
            let permissions: Vec<_> = tool.permissions().collect();
            // Permission cần thêm (`also_requires`): người gọi cần MỌI cái, ngoài một trong `permissions`.
            let also = tool.also_required();
            if permissions.is_empty() && also.is_empty() && !tool.is_for_any_signed_in() {
                failures.push(format!(
                    "tool {}: requires no permission; add `.requires(…)` or `.for_any_signed_in()`",
                    tool.name()
                ));
            }
            let read_level = |permission: &Permission| matches!(permission.risk(), Risk::Read | Risk::SensitiveData);
            // Gọi được chỉ bằng permission mức xem: một trong `permissions` (nếu có) và mọi permission cần thêm.
            let viewable = (permissions.is_empty() || permissions.iter().any(read_level))
                && also.iter().all(read_level);
            if tool.is_read_only()
                && !(permissions.is_empty() && also.is_empty())
                && !viewable
                && !READ_ONLY_EXCEPTIONS.contains(&tool.name())
            {
                failures.push(format!(
                    "tool {}: read-only but no read-level permission lets you call it ({})",
                    tool.name(),
                    permissions.iter().chain(also).map(|permission| permission.name()).collect::<Vec<_>>().join(", ")
                ));
            }
        }
        assert!(checked > 150, "only {checked} operations checked");
        assert!(failures.is_empty(), "{} problem(s):\n{}", failures.len(), failures.join("\n"));
    })
    .await
    .unwrap();
}
