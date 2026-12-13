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

/// Ngân sách công việc của một request, theo đơn vị ≈ một lần so ngắn: mỗi lệnh lên một danh sách duyệt mọi phần tử,
/// mỗi phần tử tốn (một + số byte chuỗi của nó / [`BYTES_PER_UNIT`]) cho mỗi mệnh đề bộ lọc, cộng (một + số byte chuỗi
/// hằng / [`BYTES_PER_UNIT`]) cho mỗi phần tử. Nhiều lệnh, bộ lọc nhiều mệnh đề hay chuỗi dài (đổi chữ thường Unicode
/// tốn theo độ dài) trên danh sách lớn tốn CPU theo tích các số đó; trần này chặn tích. Nhóm 10 000 người nhận vài chục
/// lệnh một mệnh đề mỗi request (client thật gửi thành viên theo lô trong ít lệnh).
const MAX_SCANNED: usize = 2_000_000;

/// Số byte chuỗi tính bằng một đơn vị của [`MAX_SCANNED`].
const BYTES_PER_UNIT: usize = 16;

/// Ngân sách byte chép vào phần tử của danh sách: lệnh ghi thuộc tính con (`members.display`, `emails.value`) hay theo
/// bộ lọc chép `value` vào mọi phần tử khớp, nên bộ nhớ tăng theo (kích thước `value` × số phần tử), không theo thân
/// request. Tính theo cận trên (mọi phần tử của danh sách), bằng độ dài JSON của `value` (trong bộ nhớ lớn hơn vài lần).
const MAX_WRITTEN: usize = 2_000_000;

/// Tổng byte của mọi chuỗi trong `value` (khoá và giá trị, mọi cấp).
fn string_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(items) => items.iter().map(string_bytes).fold(0, usize::saturating_add),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| key.len().saturating_add(string_bytes(value)))
            .fold(0, usize::saturating_add),
        _ => 0,
    }
}

/// Áp thân PATCH đã kiểm `body` lên `resource` (khoá chữ thường). `immutable`: thuộc tính không được đổi (`id`) — lệnh
/// chạm tới là `mutability`. `limits`: như [`PatchBody::parse`]; số phần tử của bản kết quả vượt `total`, hay công
/// việc vượt [`MAX_SCANNED`] / [`MAX_WRITTEN`], là `invalidValue` — kiểm TRƯỚC khi áp từng lệnh.
pub(crate) fn apply(
    resource: &mut Value,
    body: &PatchBody,
    immutable: &[&str],
    limits: &[ItemLimit],
) -> Result<(), ScimError> {
    apply_counted(resource, body, immutable, limits, &mut Work::default())
}

/// Công việc một lần áp đã làm: số lệnh đã áp và ngân sách đã tiêu ([`MAX_SCANNED`], [`MAX_WRITTEN`]) — số đo cố định,
/// không phụ thuộc máy, cho test kiểm rằng request vượt trần dừng trước khi làm việc nặng.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Work {
    /// Lệnh (hay khoá của lệnh không `path`) đã áp xong.
    pub applied: usize,
    /// Đơn vị ngân sách duyệt đã nhận (không gồm lệnh bị từ chối).
    pub scanned: usize,
    /// Byte chép đã nhận (không gồm lệnh bị từ chối).
    pub written: usize,
}

/// Như [`apply`], ghi công việc đã làm vào `work`.
pub(crate) fn apply_counted(
    resource: &mut Value,
    body: &PatchBody,
    immutable: &[&str],
    limits: &[ItemLimit],
    work: &mut Work,
) -> Result<(), ScimError> {
    let scan = |work: &mut Work,
                resource: &Value,
                path: &Path,
                value: Option<&Value>|
     -> Result<(), ScimError> {
        let Some(Value::Array(items)) = resource.get(&path.attribute) else { return Ok(()) };
        let item_units = items
            .iter()
            .map(|item| 1 + string_bytes(item) / BYTES_PER_UNIT)
            .fold(0usize, usize::saturating_add);
        let cost = match &path.filter {
            None => item_units,
            Some(filter) => {
                let literal_units = filter.clauses() + filter.literal_bytes() / BYTES_PER_UNIT;
                item_units
                    .saturating_mul(filter.clauses())
                    .saturating_add(items.len().saturating_mul(literal_units))
            }
        };
        let scanned = work.scanned.saturating_add(cost);
        let mut written = work.written;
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
        (work.scanned, work.written) = (scanned, written);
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
                    scan(work, resource, &path, Some(&value))?;
                    apply_one(resource, &kind, &path, Some(value), immutable)?;
                    work.applied += 1;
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
                scan(work, resource, &path, value.as_ref())?;
                apply_one(resource, &kind, &path, value, immutable)?;
                work.applied += 1;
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

// Đếm số lần so / dựng khoá phần tử trong test: số đo cố định cho "tuyến tính, không so từng cặp" (không đo giờ).
#[cfg(test)]
thread_local! {
    pub(super) static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn compared() {
    COMPARED.with(|count| count.set(count.get() + 1));
}

/// Như so hai [`identity`] nhưng không cấp phát: cho một phần tử so với cả danh sách.
fn same_item(left: &Value, right: &Value) -> bool {
    #[cfg(test)]
    compared();
    match (left.get("value"), right.get("value")) {
        (Some(Value::String(left)), Some(Value::String(right))) => left.eq_ignore_ascii_case(right),
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn identity(item: &Value) -> Identity {
    #[cfg(test)]
    compared();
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
#[path = "patch_tests.rs"]
mod tests;
