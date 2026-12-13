//! PATCH theo RFC 7644 §3.5.2: áp các lệnh `add` / `replace` / `remove` lên bản JSON của tài
//! nguyên (khoá chữ thường), rồi bên gọi đọc bản kết quả như thân của `PUT`. Một cách cho mọi
//! thuộc tính — không viết riêng từng đường dẫn.
//!
//! Đường dẫn hỗ trợ: `attr`, `attr.sub`, `attr[bộ lọc]`, `attr[bộ lọc].sub` (tiền tố URN lõi bỏ
//! được). Tương thích với cách Entra ID / Okta gọi:
//!
//! - `op` không phân biệt hoa thường (`Replace`, `Add`);
//! - không có `path` thì `value` là object, mỗi khoá một lệnh (`{"active": false}`), kể cả khoá
//!   `a.b` (`{"name.givenName": "Ada"}`);
//! - `remove` đường dẫn nhiều giá trị kèm `value` là mảng: chỉ bỏ các phần tử có cùng `value`
//!   (`{"op": "Remove", "path": "members", "value": [{"value": "…"}]}`);
//! - đặt `attr[type eq "work"].value` khi chưa có phần tử khớp thì thêm phần tử mới.
//!
//! Thuộc tính của lược đồ mở rộng (`urn:…:extension:…`) mà Autoxide không lưu: bỏ qua.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::error::{ScimError, ScimType};
use super::filter::{self, Filter, Literal, Op};

/// Lược đồ của thân PATCH.
pub(crate) const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
/// Nhiều lệnh nhất trong một PATCH.
const MAX_OPERATIONS: usize = 1000;

/// Trần số phần tử của một thuộc tính nhiều giá trị: tổng phần tử các lệnh của MỘT request chạm tới (`per_request`), và
/// số phần tử của nó trong bản kết quả (`total`). Kiểm trước khi áp lệnh nào: request vượt trần bị từ chối ngay, không
/// tốn CPU theo kích thước thân.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ItemLimit {
    pub attribute: &'static str,
    pub per_request: usize,
    pub total: usize,
}

/// Số lần dựng bản mới: các lần đầu dựng ngoài transaction ghi và chỉ ghi khi tài nguyên chưa đổi; lần cuối dựng dưới
/// khoá, nên request không thất bại vì ghi đồng thời.
pub(crate) const ATTEMPTS: usize = 3;

/// Trần cho thuộc tính nhiều giá trị không có trong danh sách của bên gọi (`phoneNumbers`, `addresses`… mà Autoxide
/// không lưu): client thật gửi vài phần tử.
const DEFAULT_LIMIT: usize = 100;

/// Đổi mọi khoá object (mọi cấp) sang chữ thường: tên thuộc tính SCIM không phân biệt hoa
/// thường (RFC 7643 §2.1).
pub(crate) fn lowercase_keys(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (filter::attribute_name(&key), lowercase_keys(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(lowercase_keys).collect()),
        other => other,
    }
}

/// Thân PATCH đã kiểm (RFC 7644 §3.5.2): khoá chữ thường, đúng lược đồ, không quá [`MAX_OPERATIONS`] lệnh và trong
/// trần phần tử mỗi request. Dựng MỘT lần, trước khi đọc tài nguyên: request vượt trần bị từ chối mà không chạm database.
pub(crate) struct PatchBody {
    operations: Vec<Value>,
}

impl PatchBody {
    /// Kiểm thân JSON thô `body` theo `limits` (thuộc tính không nêu: [`DEFAULT_LIMIT`]); vượt là `invalidValue`.
    pub(crate) fn parse(body: &Value, limits: &[ItemLimit]) -> Result<PatchBody, ScimError> {
        let body = lowercase_keys(body.clone());
        let schemas_ok = body.get("schemas").and_then(Value::as_array).is_some_and(|schemas| {
            schemas.iter().any(|schema| schema.as_str() == Some(PATCH_SCHEMA))
        });
        if !schemas_ok {
            return Err(ScimError::bad(
                ScimType::InvalidSyntax,
                format!("`schemas` must contain `{PATCH_SCHEMA}`."),
            ));
        }
        let Some(Value::Array(operations)) = body.as_object().and_then(|map| map.get("operations"))
        else {
            return Err(ScimError::bad(ScimType::InvalidSyntax, "`Operations` must be an array."));
        };
        if operations.len() > MAX_OPERATIONS {
            return Err(ScimError::bad(
                ScimType::InvalidSyntax,
                format!("At most {MAX_OPERATIONS} operations per request."),
            ));
        }
        check_request_size(operations, limits)?;
        Ok(PatchBody { operations: operations.clone() })
    }
}

/// Ngân sách công việc của một request: tổng (số phần tử của danh sách × số mệnh đề bộ lọc, tối thiểu một) mà các lệnh
/// phải duyệt. Nhiều lệnh nhỏ, hay bộ lọc nhiều mệnh đề, trên nhóm lớn tốn CPU theo tích các số đó; trần này chặn tích.
/// Nhóm 10 000 người nhận 200 lệnh một mệnh đề.
const MAX_SCANNED: usize = 2_000_000;

/// Ngân sách byte chép vào phần tử của danh sách: lệnh ghi thuộc tính con (`members.display`, `emails.value`) hay theo
/// bộ lọc chép `value` vào mọi phần tử khớp, nên bộ nhớ tăng theo (kích thước `value` × số phần tử), không theo thân
/// request. Tính theo cận trên (mọi phần tử của danh sách).
const MAX_WRITTEN: usize = 2_000_000;

/// Áp thân PATCH đã kiểm `body` lên `resource` (khoá chữ thường). `immutable`: thuộc tính không được đổi (`id`) — lệnh
/// chạm tới là `mutability`. `limits`: như [`PatchBody::parse`]; số phần tử của bản kết quả vượt `total`, hay công
/// việc vượt [`MAX_SCANNED`] / [`MAX_WRITTEN`], là `invalidValue` — kiểm TRƯỚC khi áp từng lệnh.
pub(crate) fn apply(
    resource: &mut Value,
    body: &PatchBody,
    immutable: &[&str],
    limits: &[ItemLimit],
) -> Result<(), ScimError> {
    let (mut scanned, mut written) = (0usize, 0usize);
    let mut scan = |resource: &Value,
                    path: &Path,
                    value: Option<&Value>|
     -> Result<(), ScimError> {
        let Some(Value::Array(items)) = resource.get(&path.attribute) else { return Ok(()) };
        let clauses = path.filter.as_ref().map_or(1, Filter::clauses).max(1);
        scanned = scanned.saturating_add(items.len().saturating_mul(clauses));
        if (path.sub.is_some() || path.filter.is_some())
            && let Some(value) = value
        {
            let size = value.to_string().len();
            written = written.saturating_add(size.saturating_mul(items.len()));
        }
        if scanned > MAX_SCANNED || written > MAX_WRITTEN {
            return Err(ScimError::invalid_value(format!(
                "Too much work on `{}` for its size; put the entries into fewer, simpler operations.",
                path.attribute
            )));
        }
        Ok(())
    };
    for (index, operation) in body.operations.iter().enumerate() {
        let kind =
            operation.get("op").and_then(Value::as_str).map(str::to_ascii_lowercase).ok_or_else(
                || {
                    ScimError::bad(
                        ScimType::InvalidSyntax,
                        format!("Operations[{index}].op is missing."),
                    )
                },
            )?;
        let path =
            operation.get("path").and_then(Value::as_str).filter(|path| !path.trim().is_empty());
        let value = operation.get("value").cloned();
        match (kind.as_str(), path) {
            ("add" | "replace", None) => {
                let Some(Value::Object(map)) = value else {
                    return Err(ScimError::bad(
                        ScimType::InvalidValue,
                        format!("Operations[{index}]: without `path`, `value` must be an object."),
                    ));
                };
                for (key, value) in map {
                    let path = Path::parse(&key)?;
                    scan(resource, &path, Some(&value))?;
                    apply_one(resource, &kind, &path, Some(value), immutable)?;
                }
            }
            ("remove", None) => {
                return Err(ScimError::bad(
                    ScimType::NoTarget,
                    format!("Operations[{index}]: `remove` needs a `path`."),
                ));
            }
            ("add" | "replace" | "remove", Some(path)) => {
                let path = Path::parse(path)?;
                if kind != "remove" && value.is_none() {
                    return Err(ScimError::invalid_value(format!(
                        "Operations[{index}]: `{kind}` needs a `value`."
                    )));
                }
                scan(resource, &path, value.as_ref())?;
                apply_one(resource, &kind, &path, value, immutable)?;
            }
            _ => {
                return Err(ScimError::bad(
                    ScimType::InvalidSyntax,
                    format!("Operations[{index}].op must be `add`, `replace` or `remove`."),
                ));
            }
        }
    }
    check_result_size(resource, limits)
}

fn limit_of(limits: &[ItemLimit], attribute: &str) -> ItemLimit {
    limits.iter().find(|limit| limit.attribute == attribute).copied().unwrap_or(ItemLimit {
        attribute: "",
        per_request: DEFAULT_LIMIT,
        total: DEFAULT_LIMIT,
    })
}

/// Tổng phần tử mỗi thuộc tính nhiều giá trị mà các lệnh chạm tới, so với trần `per_request`: giá trị mảng đếm số phần
/// tử; lệnh theo bộ lọc (`members[value eq "…"]`) hay một phần tử lẻ lên thuộc tính có trần riêng đếm một; giá trị đơn
/// lên thuộc tính khác (`active`, `name.givenName`) không đếm. Chạy trước mọi lệnh. Đường dẫn sai để vòng áp lệnh báo
/// (đúng chỉ số lệnh).
fn check_request_size(operations: &[Value], limits: &[ItemLimit]) -> Result<(), ScimError> {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut count = |path: &str, value: Option<&Value>| {
        let Ok(path) = Path::parse(path) else { return };
        if path.extension {
            return;
        }
        let items = match value {
            Some(Value::Array(items)) => items.len(),
            _ if path.filter.is_some()
                || limits.iter().any(|limit| limit.attribute == path.attribute) =>
            {
                1
            }
            _ => return,
        };
        *counts.entry(path.attribute).or_default() += items;
    };
    for operation in operations {
        let value = operation.get("value");
        match operation.get("path").and_then(Value::as_str).filter(|path| !path.trim().is_empty()) {
            Some(path) => count(path, value),
            None => {
                if let Some(Value::Object(map)) = value {
                    for (key, value) in map {
                        count(key, Some(value));
                    }
                }
            }
        }
    }
    for (attribute, items) in counts {
        let limit = limit_of(limits, &attribute);
        if items > limit.per_request {
            return Err(ScimError::invalid_value(format!(
                "A request may touch at most {} `{attribute}` entries; send the rest in further requests.",
                limit.per_request
            )));
        }
    }
    Ok(())
}

/// Số phần tử của mỗi thuộc tính nhiều giá trị trong bản kết quả, so với trần `total`.
fn check_result_size(resource: &Value, limits: &[ItemLimit]) -> Result<(), ScimError> {
    let Some(object) = resource.as_object() else { return Ok(()) };
    for (attribute, value) in object {
        if let Value::Array(items) = value {
            let limit = limit_of(limits, attribute);
            if items.len() > limit.total {
                return Err(ScimError::invalid_value(format!(
                    "`{attribute}` may hold at most {} entries.",
                    limit.total
                )));
            }
        }
    }
    Ok(())
}

/// Danh sách thêm / gỡ ngắn hơn ngưỡng này so từng cặp (không cấp phát; mỗi phần tử có sẵn duyệt vài lần); dài hơn thì
/// dựng tập khoá một lần.
const SMALL: usize = 8;

/// Đường dẫn đã phân tích: thuộc tính, bộ lọc giá trị, thuộc tính con.
#[derive(Debug)]
struct Path {
    attribute: String,
    filter: Option<Filter>,
    sub: Option<String>,
    /// Thuộc tính của lược đồ mở rộng: bỏ qua.
    extension: bool,
}

impl Path {
    fn parse(raw: &str) -> Result<Path, ScimError> {
        let raw = raw.trim();
        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("urn:") && filter::attribute_name(raw) == lower {
            // Không phải lược đồ lõi (vd `urn:…:extension:enterprise:2.0:User:department`).
            return Ok(Path { attribute: lower, filter: None, sub: None, extension: true });
        }
        let name = filter::attribute_name(raw);
        let (head, filter, rest) = match name.find('[') {
            Some(open) => {
                let close = name.rfind(']').filter(|close| *close > open).ok_or_else(|| {
                    ScimError::bad(ScimType::InvalidPath, format!("`{raw}`: `[` is not closed."))
                })?;
                // Bộ lọc giữ nguyên hoa thường của giá trị: cắt từ chuỗi gốc theo cùng vị trí
                // (tên thuộc tính chỉ ASCII; tiền tố URN bỏ đi có cùng độ dài ở cả hai).
                let offset = raw.len() - name.len();
                let inner = raw.get(offset + open + 1..offset + close).unwrap_or_default();
                let rest = name.get(close + 1..).unwrap_or_default();
                (name[..open].to_owned(), Some(filter::parse(inner)?), rest.to_owned())
            }
            None => match name.split_once('.') {
                Some((head, sub)) => (head.to_owned(), None, format!(".{sub}")),
                None => (name.clone(), None, String::new()),
            },
        };
        let sub = match rest.as_str() {
            "" => None,
            rest => match rest.strip_prefix('.') {
                Some(sub) if !sub.is_empty() && !sub.contains('.') => Some(sub.to_owned()),
                _ => {
                    return Err(ScimError::bad(
                        ScimType::InvalidPath,
                        format!("`{raw}` is not a supported path."),
                    ));
                }
            },
        };
        if head.is_empty() {
            return Err(ScimError::bad(
                ScimType::InvalidPath,
                format!("`{raw}` has no attribute."),
            ));
        }
        Ok(Path { attribute: head, filter, sub, extension: false })
    }
}

fn apply_one(
    resource: &mut Value,
    kind: &str,
    path: &Path,
    value: Option<Value>,
    immutable: &[&str],
) -> Result<(), ScimError> {
    if path.extension || path.attribute == "schemas" || path.attribute == "meta" {
        return Ok(());
    }
    if immutable.contains(&path.attribute.as_str()) {
        return Err(ScimError::bad(
            ScimType::Mutability,
            format!("`{}` cannot be changed.", path.attribute),
        ));
    }
    let value = value.map(lowercase_keys);
    let Some(object) = resource.as_object_mut() else {
        return Err(ScimError::invalid_value("The resource is not an object."));
    };
    match &path.filter {
        None => apply_plain(object, kind, &path.attribute, path.sub.as_deref(), value),
        Some(filter) => {
            apply_filtered(object, kind, &path.attribute, filter, path.sub.as_deref(), value)
        }
    }
}

/// `attr` hay `attr.sub`, không bộ lọc.
fn apply_plain(
    object: &mut Map<String, Value>,
    kind: &str,
    attribute: &str,
    sub: Option<&str>,
    value: Option<Value>,
) -> Result<(), ScimError> {
    if let Some(sub) = sub {
        let parent =
            object.entry(attribute.to_owned()).or_insert_with(|| Value::Object(Map::new()));
        if parent.is_null() {
            *parent = Value::Object(Map::new());
        }
        // `emails.value` trên thuộc tính nhiều giá trị: áp cho mọi phần tử (RFC 7644 §3.5.2).
        if let Value::Array(items) = parent {
            for item in items.iter_mut().filter_map(Value::as_object_mut) {
                set_or_remove(item, kind, sub, value.clone());
            }
            return Ok(());
        }
        let Some(parent) = parent.as_object_mut() else {
            return Err(ScimError::bad(
                ScimType::InvalidPath,
                format!("`{attribute}` has no sub-attributes."),
            ));
        };
        set_or_remove(parent, kind, sub, value);
        return Ok(());
    }
    match (kind, object.get_mut(attribute), value) {
        // Thêm vào thuộc tính nhiều giá trị: nối, bỏ phần tử đã có. So bằng tập khoá (`identity`): thời gian tuyến tính
        // theo số phần tử, không so từng cặp.
        ("add", Some(Value::Array(items)), Some(Value::Array(new))) if new.len() <= SMALL => {
            for item in new {
                if !items.iter().any(|existing| same_item(existing, &item)) {
                    items.push(item);
                }
            }
        }
        ("add", Some(Value::Array(items)), Some(Value::Array(new))) => {
            let mut seen: HashSet<Identity> = items.iter().map(identity).collect();
            for item in new {
                if seen.insert(identity(&item)) {
                    items.push(item);
                }
            }
        }
        ("add", Some(Value::Array(items)), Some(item)) => {
            if !items.iter().any(|existing| same_item(existing, &item)) {
                items.push(item);
            }
        }
        // Thêm / thay object con: gộp từng khoá (RFC 7644 §3.5.2.1 với thuộc tính phức hợp).
        ("add" | "replace", Some(Value::Object(current)), Some(Value::Object(new))) => {
            for (key, value) in new {
                current.insert(key, value);
            }
        }
        // Bỏ các phần tử có cùng `value` (Entra ID gửi kiểu này cho `members`).
        ("remove", Some(Value::Array(items)), Some(Value::Array(gone))) if gone.len() <= SMALL => {
            items.retain(|item| !gone.iter().any(|gone| same_item(item, gone)));
        }
        ("remove", Some(Value::Array(items)), Some(Value::Array(gone))) => {
            let gone: HashSet<Identity> = gone.iter().map(identity).collect();
            items.retain(|item| !gone.contains(&identity(item)));
        }
        ("remove", _, _) => {
            object.remove(attribute);
        }
        (_, _, Some(value)) => {
            object.insert(attribute.to_owned(), value);
        }
        (_, _, None) => {}
    }
    Ok(())
}

/// `attr[bộ lọc]` hay `attr[bộ lọc].sub`.
fn apply_filtered(
    object: &mut Map<String, Value>,
    kind: &str,
    attribute: &str,
    filter: &Filter,
    sub: Option<&str>,
    value: Option<Value>,
) -> Result<(), ScimError> {
    let items = object.entry(attribute.to_owned()).or_insert_with(|| Value::Array(Vec::new()));
    if items.is_null() {
        *items = Value::Array(Vec::new());
    }
    let Value::Array(items) = items else {
        return Err(ScimError::bad(
            ScimType::InvalidPath,
            format!("`{attribute}` is not multi-valued; a value filter needs a list."),
        ));
    };
    let matched: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| filter.matches(item))
        .map(|(index, _)| index)
        .collect();
    match (kind, sub) {
        ("remove", None) => {
            let matched: HashSet<usize> = matched.into_iter().collect();
            let mut index = 0;
            items.retain(|_| {
                let keep = !matched.contains(&index);
                index += 1;
                keep
            });
        }
        (_, Some(sub)) => {
            if matched.is_empty() {
                if kind == "remove" {
                    return Ok(());
                }
                // Chưa có phần tử khớp: thêm phần tử dựng từ các điều kiện `eq` của bộ lọc.
                let mut item = Map::new();
                seed(filter, &mut item);
                if let Some(value) = value {
                    item.insert(sub.to_owned(), value);
                }
                items.push(Value::Object(item));
                return Ok(());
            }
            for index in matched {
                if let Some(item) = items.get_mut(index).and_then(Value::as_object_mut) {
                    set_or_remove(item, kind, sub, value.clone());
                }
            }
        }
        (_, None) => {
            if matched.is_empty() {
                if kind == "add" {
                    if let Some(value) = value {
                        items.push(value);
                    }
                    return Ok(());
                }
                return Err(ScimError::bad(
                    ScimType::NoTarget,
                    format!("No `{attribute}` matches the filter."),
                ));
            }
            for index in matched {
                if let (Some(slot), Some(value)) = (items.get_mut(index), value.clone()) {
                    *slot = value;
                }
            }
        }
    }
    Ok(())
}

fn set_or_remove(item: &mut Map<String, Value>, kind: &str, key: &str, value: Option<Value>) {
    match (kind, value) {
        ("remove", _) => {
            item.remove(key);
        }
        (_, Some(value)) => {
            item.insert(key.to_owned(), value);
        }
        (_, None) => {}
    }
}

/// Điều kiện `eq` (nối bằng `and`) của bộ lọc thành các trường của phần tử mới.
fn seed(filter: &Filter, item: &mut Map<String, Value>) {
    match filter {
        Filter::And(left, right) => {
            seed(left, item);
            seed(right, item);
        }
        Filter::Compare { attribute, op: Op::Eq, value } => {
            let value = match value {
                Literal::Text(text) => Value::String(text.clone()),
                Literal::Bool(flag) => Value::Bool(*flag),
                Literal::Number(_) | Literal::Null => return,
            };
            item.insert(attribute.clone(), value);
        }
        _ => {}
    }
}

/// Khoá so "cùng một phần tử" của thuộc tính nhiều giá trị: hai phần tử là một khi cùng `value` (thành viên, email;
/// chuỗi không phân biệt hoa thường ASCII), không có `value` thì khi bằng nhau.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Identity {
    /// `value` là chuỗi: chữ thường ASCII.
    Text(String),
    /// `value` không phải chuỗi: dạng chuẩn của nó.
    Value(String),
    /// Không có `value`: dạng chuẩn của cả phần tử.
    Whole(String),
}

/// Như so hai [`identity`] nhưng không cấp phát: cho một phần tử so với cả danh sách.
fn same_item(left: &Value, right: &Value) -> bool {
    match (left.get("value"), right.get("value")) {
        (Some(Value::String(left)), Some(Value::String(right))) => left.eq_ignore_ascii_case(right),
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn identity(item: &Value) -> Identity {
    match item.get("value") {
        Some(Value::String(text)) => Identity::Text(text.to_ascii_lowercase()),
        Some(value) => Identity::Value(canonical(value)),
        None => Identity::Whole(canonical(item)),
    }
}

/// Chuỗi JSON với khoá object đã sắp: hai giá trị bằng nhau cho cùng chuỗi, dù thứ tự khoá lúc nhận khác nhau.
fn canonical(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    if let Some(value) = map.get(key) {
                        write(value, out);
                    }
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Kiểm thân rồi áp, như bên gọi thật.
    fn run(
        resource: &mut Value,
        body: &Value,
        immutable: &[&str],
        limits: &[ItemLimit],
    ) -> Result<(), ScimError> {
        let body = PatchBody::parse(body, limits)?;
        apply(resource, &body, immutable, limits)
    }

    fn patch(operations: Value) -> Value {
        json!({"schemas": [PATCH_SCHEMA], "Operations": operations})
    }

    fn user() -> Value {
        lowercase_keys(json!({
            "id": "1",
            "userName": "ada@example.com",
            "active": true,
            "name": {"givenName": "Ada", "familyName": "Lovelace"},
            "emails": [{"value": "ada@example.com", "type": "work", "primary": true}],
        }))
    }

    #[test]
    fn replace_active_kieu_entra_va_okta() {
        let mut resource = user();
        // Entra ID: `Replace`, path, giá trị chuỗi "False".
        let body = patch(json!([{"op": "Replace", "path": "active", "value": "False"}]));
        run(&mut resource, &body, &["id"], &[]).unwrap();
        assert_eq!(resource["active"], "False");
        // Okta: không path, value là object.
        let body = patch(json!([{"op": "replace", "value": {"active": true}}]));
        run(&mut resource, &body, &["id"], &[]).unwrap();
        assert_eq!(resource["active"], true);
    }

    #[test]
    fn duong_dan_co_bo_loc_va_thuoc_tinh_con() {
        let mut resource = user();
        let body = patch(json!([
            {"op": "replace", "path": "emails[type eq \"work\"].value", "value": "ADA@new.example"},
            {"op": "add", "path": "name.givenName", "value": "Augusta"},
            {"op": "add", "value": {"name.familyName": "King", "externalId": "e-1"}},
            {"op": "add", "path": "emails[type eq \"home\"].value", "value": "home@example.com"},
        ]));
        run(&mut resource, &body, &["id"], &[]).unwrap();
        assert_eq!(resource["emails"][0]["value"], "ADA@new.example");
        assert_eq!(resource["emails"][1], json!({"type": "home", "value": "home@example.com"}));
        assert_eq!(resource["name"]["givenname"], "Augusta");
        assert_eq!(resource["name"]["familyname"], "King");
        assert_eq!(resource["externalid"], "e-1");
        let body = patch(json!([{"op": "remove", "path": "emails[type eq \"home\"]"}]));
        run(&mut resource, &body, &["id"], &[]).unwrap();
        assert_eq!(resource["emails"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn them_va_bo_thanh_vien() {
        let mut group = lowercase_keys(json!({"displayName": "Sales", "members": []}));
        let body = patch(json!([
            {"op": "add", "path": "members", "value": [{"value": "a"}, {"value": "b"}]},
            {"op": "add", "path": "members", "value": [{"value": "a"}]},
        ]));
        run(&mut group, &body, &["id"], &[]).unwrap();
        assert_eq!(group["members"].as_array().unwrap().len(), 2);
        // Entra ID: remove kèm value.
        let body = patch(json!([{"op": "Remove", "path": "members", "value": [{"value": "a"}]}]));
        run(&mut group, &body, &["id"], &[]).unwrap();
        assert_eq!(group["members"], json!([{"value": "b"}]));
        // Chuẩn: remove theo bộ lọc.
        let body = patch(json!([{"op": "remove", "path": "members[value eq \"b\"]"}]));
        run(&mut group, &body, &["id"], &[]).unwrap();
        assert_eq!(group["members"], json!([]));
    }

    #[test]
    fn loi_theo_rfc() {
        let mut resource = user();
        let wrong_schema = json!({"schemas": ["x"], "Operations": []});
        assert_eq!(
            run(&mut resource, &wrong_schema, &[], &[]).unwrap_err().body()["scimType"],
            "invalidSyntax"
        );
        let body = patch(json!([{"op": "replace", "path": "id", "value": "2"}]));
        assert_eq!(
            run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"],
            "mutability"
        );
        let body = patch(json!([{"op": "remove"}]));
        assert_eq!(
            run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"],
            "noTarget"
        );
        let body = patch(json!([{"op": "move", "path": "active"}]));
        assert_eq!(
            run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"],
            "invalidSyntax"
        );
        let body = patch(json!([{"op": "replace", "path": "emails[type eq \"x\"]", "value": {}}]));
        assert_eq!(
            run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"],
            "noTarget"
        );
        // Lược đồ mở rộng: bỏ qua, không lỗi.
        let body = patch(
            json!([{"op": "add", "path": "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:department", "value": "R&D"}]),
        );
        run(&mut resource, &body, &["id"], &[]).unwrap();
        assert!(resource.get("department").is_none());
    }

    #[test]
    fn tran_phan_tu_moi_request_va_ket_qua() {
        const LIMITS: &[ItemLimit] =
            &[ItemLimit { attribute: "members", per_request: 3, total: 4 }];
        let mut group =
            lowercase_keys(json!({"displayName": "Sales", "members": [{"value": "a"}]}));
        let add = |values: &[&str]| {
            let values: Vec<Value> = values.iter().map(|value| json!({"value": value})).collect();
            json!({"op": "add", "path": "members", "value": values})
        };
        // Tổng của mọi lệnh trong request, kể cả lệnh theo bộ lọc.
        let body = patch(
            json!([add(&["b", "c"]), {"op": "remove", "path": "members[value eq \"a\"]"}, add(&["d"])]),
        );
        let refused = run(&mut group, &body, &["id"], LIMITS).unwrap_err();
        assert_eq!(refused.body()["scimType"], "invalidValue");
        assert_eq!(group["members"].as_array().unwrap().len(), 1, "chưa áp lệnh nào");
        // Trong trần request nhưng kết quả vượt trần.
        run(&mut group, &patch(json!([add(&["b", "c"])])), &["id"], LIMITS).unwrap();
        let refused = run(&mut group, &patch(json!([add(&["d", "e"])])), &["id"], LIMITS);
        assert_eq!(refused.unwrap_err().body()["scimType"], "invalidValue");
        // Thuộc tính không nêu: trần mặc định; không path cũng đếm.
        let many: Vec<Value> = (0..=DEFAULT_LIMIT).map(|index| json!({"value": index})).collect();
        let body = patch(json!([{"op": "add", "value": {"phoneNumbers": many}}]));
        assert!(run(&mut user(), &body, &["id"], &[]).is_err());
    }

    #[test]
    fn so_khop_phan_tu_giong_cach_cu_va_nhanh() {
        // Khoá chuỗi không phân biệt hoa thường; khác kiểu `value` là khác phần tử; không `value` thì so cả phần tử,
        // không phụ thuộc thứ tự khoá.
        assert_eq!(
            identity(&json!({"value": "Ada@X"})),
            identity(&json!({"value": "ada@x", "type": "work"}))
        );
        assert_ne!(identity(&json!({"value": "1"})), identity(&json!({"value": 1})));
        assert_eq!(identity(&json!({"a": 1, "b": [2]})), identity(&json!({"b": [2], "a": 1})));
        assert_ne!(identity(&json!({"a": 1})), identity(&json!({"a": 1.0})));
        // Nhóm 10 000 thành viên, thêm rồi gỡ 1000: tuyến tính, không so từng cặp.
        const LIMITS: &[ItemLimit] =
            &[ItemLimit { attribute: "members", per_request: 1000, total: 10_000 }];
        let existing: Vec<Value> =
            (0..9_000).map(|index| json!({"value": format!("m{index}")})).collect();
        let mut group = lowercase_keys(json!({"displayName": "All", "members": existing}));
        let new: Vec<Value> =
            (0..1000).map(|index| json!({"value": format!("N{index}")})).collect();
        let started = std::time::Instant::now();
        run(
            &mut group,
            &patch(json!([{"op": "add", "path": "members", "value": new}])),
            &["id"],
            LIMITS,
        )
        .unwrap();
        let gone: Vec<Value> =
            (0..1000).map(|index| json!({"value": format!("M{index}")})).collect();
        run(
            &mut group,
            &patch(json!([{"op": "remove", "path": "members", "value": gone}])),
            &["id"],
            LIMITS,
        )
        .unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(group["members"].as_array().unwrap().len(), 9_000);
    }

    #[test]
    fn nhieu_lenh_nho_tren_nhom_lon_co_tran() {
        const LIMITS: &[ItemLimit] =
            &[ItemLimit { attribute: "members", per_request: 1000, total: 10_000 }];
        let existing: Vec<Value> =
            (0..9_000).map(|index| json!({"value": format!("m{index}")})).collect();
        let group = lowercase_keys(json!({"displayName": "All", "members": existing}));
        let ops = |count: usize| {
            let ops: Vec<Value> = (0..count)
                .map(|index| {
                    json!({"op": "add", "path": "members", "value": [{"value": format!("n{index}")}]})
                })
                .collect();
            patch(json!(ops))
        };
        let started = std::time::Instant::now();
        let mut small = group.clone();
        run(&mut small, &ops(200), &["id"], LIMITS).unwrap();
        assert_eq!(small["members"].as_array().unwrap().len(), 9_200);
        let refused = run(&mut group.clone(), &ops(1000), &["id"], LIMITS).unwrap_err();
        assert_eq!(refused.body()["scimType"], "invalidValue");
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn bo_loc_nhieu_menh_de_va_thuoc_tinh_con_co_tran() {
        const LIMITS: &[ItemLimit] =
            &[ItemLimit { attribute: "members", per_request: 1000, total: 10_000 }];
        let existing: Vec<Value> =
            (0..10_000).map(|index| json!({"value": format!("m{index}")})).collect();
        let group = lowercase_keys(json!({"displayName": "All", "members": existing}));
        let started = std::time::Instant::now();
        // 200 lệnh, mỗi lệnh bộ lọc 87 mệnh đề `or`: tích vượt ngân sách, bị từ chối trước khi duyệt hết.
        let filter =
            (0..87).map(|index| format!("value eq \"x{index}\"")).collect::<Vec<_>>().join(" or ");
        let ops: Vec<Value> = (0..200)
            .map(|_| json!({"op": "remove", "path": format!("members[{filter}]")}))
            .collect();
        let refused = run(&mut group.clone(), &patch(json!(ops)), &["id"], LIMITS).unwrap_err();
        assert_eq!(refused.body()["scimType"], "invalidValue");
        // Ghi thuộc tính con chép `value` vào mọi phần tử: 100 KB × 10 000 bị từ chối, chuỗi ngắn thì được.
        let big = "x".repeat(100_000);
        let body = patch(json!([{"op": "replace", "path": "members.display", "value": big}]));
        let refused = run(&mut group.clone(), &body, &["id"], LIMITS).unwrap_err();
        assert_eq!(refused.body()["scimType"], "invalidValue");
        let body = patch(json!([{"op": "replace", "path": "members.display", "value": "Staff"}]));
        let mut small = group.clone();
        run(&mut small, &body, &["id"], LIMITS).unwrap();
        assert_eq!(small["members"][9_999]["display"], "Staff");
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    }
}
