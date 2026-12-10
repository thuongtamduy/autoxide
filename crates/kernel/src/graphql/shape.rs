// Hình của giá trị GraphQL đã chiếu và các hàm nhỏ dùng chung: dựng `TypeRef`, đổi JSON của REST thành giá trị
// field (mượn hay sở hữu), tên hợp lệ GraphQL.

use std::collections::HashSet;

use async_graphql::dynamic::{FieldValue, TypeRef};
use serde_json::Value as Json;

use super::limits::escaped_len;

// Hình của một giá trị: scalar (tên kiểu), object có tên, hay danh sách.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shape {
    Scalar(&'static str),
    Object(String),
    List(Box<Shape>),
}

impl Shape {
    pub(super) fn type_ref(&self, non_null: bool) -> TypeRef {
        let inner = match self {
            Shape::Scalar(name) => TypeRef::named(*name),
            Shape::Object(name) => TypeRef::named(name.clone()),
            Shape::List(item) => TypeRef::List(Box::new(item.type_ref(false))),
        };
        if non_null { TypeRef::NonNull(Box::new(inner)) } else { inner }
    }

    // Tên dùng ghép tên connection (`<Tên>Connection`).
    pub(super) fn name(&self) -> String {
        match self {
            Shape::Scalar(name) => (*name).to_owned(),
            Shape::Object(name) => name.clone(),
            Shape::List(item) => format!("{}List", item.name()),
        }
    }
}

// Giá trị field từ JSON mượn được: object giữ nguyên `&Json` để field con đọc tiếp.
pub(super) fn borrowed<'a>(value: &'a Json, shape: &Shape) -> Option<FieldValue<'a>> {
    match (value, shape) {
        (Json::Null, _) => None,
        (_, Shape::Object(_)) => Some(FieldValue::borrowed_any(value)),
        (Json::Array(items), Shape::List(item)) => Some(FieldValue::list(
            items.iter().map(|value| borrowed(value, item).unwrap_or(FieldValue::NULL)),
        )),
        _ => async_graphql::Value::from_json(value.clone()).ok().map(FieldValue::value),
    }
}

// Số byte giá trị mà response dựng ra cho `value` (gần đúng, cận dưới): giá trị lá và scalar `JSON` bị chép thành
// `async_graphql::Value`; object chỉ được mượn, nhưng response dựng cho MỖI object một map với một mục cho mỗi field
// con được chọn (đếm cả alias và `__typename` — `__typename` do thư viện tự trả, không resolver nào của ta tính nó),
// mỗi mục giữ bản sao tên trả về. Không nhân theo field chọn thì alias (dài) lặp trên danh sách dài nhân đầu ra mà
// ngân sách không thấy. Chuỗi tính theo cỡ sau escape JSON (`limits::escaped_len`).
// Đo bằng `size_of`: một `async_graphql::Value` chiếm 72 byte, một mục của object (`IndexMap`) khoảng 96 byte;
// thư viện còn chép giá trị thêm khi dựng response, nên đây là cận dưới.
pub(super) const PER_VALUE: usize = 72;
pub(super) const PER_ENTRY: usize = 96;

// Chi phí một mục của object dựng ra: tên trả về (alias tới 256 byte, chép vào mỗi object) cộng phần cố định.
pub(super) fn entry_bytes(key: &str) -> usize {
    escaped_len(key).saturating_add(PER_ENTRY)
}

// Chi phí một object dựng ra; `entries`: tổng `entry_bytes` của các field được chọn trên nó.
pub(super) fn object_bytes(entries: usize) -> usize {
    PER_VALUE.saturating_add(entries)
}

pub(super) fn copied_bytes(value: &Json, shape: &Shape, entries: usize) -> usize {
    match (value, shape) {
        (Json::Null, _) => PER_VALUE,
        (_, Shape::Object(_)) => object_bytes(entries),
        (Json::Array(items), Shape::List(item)) => items
            .iter()
            .map(|value| copied_bytes(value, item, entries))
            .fold(PER_VALUE, usize::saturating_add),
        _ => json_bytes(value),
    }
}

pub(super) fn json_bytes(value: &Json) -> usize {
    match value {
        Json::String(text) => escaped_len(text).saturating_add(PER_VALUE),
        Json::Array(items) => items.iter().map(json_bytes).fold(PER_VALUE, usize::saturating_add),
        Json::Object(map) => map
            .iter()
            .map(|(key, value)| entry_bytes(key).saturating_add(json_bytes(value)))
            .fold(PER_VALUE, usize::saturating_add),
        _ => PER_VALUE,
    }
}

// Giá trị field từ JSON sở hữu (kết quả của một lời gọi REST).
pub(super) fn owned(value: Json, shape: &Shape) -> Option<FieldValue<'static>> {
    match (value, shape) {
        (Json::Null, _) => None,
        (value, Shape::Object(_)) => Some(FieldValue::owned_any(value)),
        (Json::Array(items), Shape::List(item)) => Some(FieldValue::list(
            items.into_iter().map(|value| owned(value, item).unwrap_or(FieldValue::NULL)),
        )),
        (value, _) => async_graphql::Value::from_json(value).ok().map(FieldValue::value),
    }
}

// Tên hợp lệ GraphQL (`[_A-Za-z][_0-9A-Za-z]*`, không bắt đầu bằng `__`).
pub(super) fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with("__")
}

pub(super) fn sanitize(name: &str) -> String {
    let mut clean: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if !valid_name(&clean) {
        clean.insert(0, 'p');
    }
    clean
}

// `name` chưa dùng trong `names` (thêm `_` cho tới khi khác).
pub(super) fn free_name(mut name: String, names: &mut HashSet<String>) -> String {
    while names.contains(&name) {
        name.push('_');
    }
    names.insert(name.clone());
    name
}

/// `snake_case` → `PascalCase`.
pub(super) fn pascal(name: &str) -> String {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_graphql_hop_le() {
        assert!(valid_name("notes_list"));
        assert!(!valid_name("__schema"));
        assert!(!valid_name("2fa"));
        assert!(!valid_name("a-b"));
        assert_eq!(pascal("organizations_list_units"), "OrganizationsListUnits");
        assert_eq!(sanitize("2fa"), "p2fa");
    }
}
