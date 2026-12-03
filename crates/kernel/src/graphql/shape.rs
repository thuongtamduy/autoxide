// Hình của giá trị GraphQL đã chiếu và các hàm nhỏ dùng chung: dựng `TypeRef`, đổi JSON của REST thành giá trị
// field (mượn hay sở hữu), tên hợp lệ GraphQL.

use std::collections::HashSet;

use async_graphql::dynamic::{FieldValue, TypeRef};
use serde_json::Value as Json;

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
        assert_eq!(pascal("kernel_list_record_notes"), "KernelListRecordNotes");
        assert_eq!(sanitize("2fa"), "p2fa");
    }
}
