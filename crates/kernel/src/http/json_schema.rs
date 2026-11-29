//! [`JsonSchema`]: a schema written as JSON, for a field whose shape a derive cannot express
//! (`#[schema(schema_with = …)]`), without naming `utoipa`.

use serde_json::Value;

/// A JSON Schema (OpenAPI 3.1 dialect) written as JSON, for `#[schema(schema_with = function)]` on a field of a
/// type with `#[derive(Schema)]`: the function returns `JsonSchema::new(json!({…}))`. Use it when the field's Rust
/// type says less than the API promises — a `serde_json::Value` that is always one of a few shapes:
///
/// ```
/// use autoxide_kernel::http::JsonSchema;
///
/// fn answer() -> JsonSchema {
///     JsonSchema::new(serde_json::json!({
///         "oneOf": [{"type": "string"}, {"type": "number"}],
///         "description": "A string, or a number for `number` fields.",
///     }))
/// }
/// # let _ = answer();
/// ```
///
/// A value that is not a schema the documentation generator understands becomes an empty schema (any value), and
/// keywords it does not model are dropped (a schema with a top-level `type` keeps only object keywords, so put
/// `oneOf` / `anyOf` at the top without `type`): a typo never stops the server, and the OpenAPI snapshot test
/// shows what the document really says.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonSchema(Value);

impl JsonSchema {
    /// The schema `value`.
    pub fn new(value: Value) -> Self {
        JsonSchema(value)
    }

    /// The schema as JSON.
    pub fn as_value(&self) -> &Value {
        &self.0
    }
}

// Cài trait của utoipa cho kiểu kernel: chi tiết bên trong, ngoài hợp đồng (D-20261128-library-layer-plan mục 1).
// `schema_with` của utoipa nhận hàm trả `impl Into<RefOr<Schema>>`; đọc JSON thành `Schema` của utoipa (cùng kiểu
// nó tự tuần tự hoá ra), sai thì là schema rỗng — không dừng chương trình.
impl From<JsonSchema> for utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    fn from(schema: JsonSchema) -> Self {
        let parsed = serde_json::from_value::<utoipa::openapi::schema::Schema>(schema.0)
            .unwrap_or_else(|_| utoipa::openapi::schema::Schema::Object(Default::default()));
        utoipa::openapi::RefOr::T(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use utoipa::openapi::RefOr;
    use utoipa::openapi::schema::{ArrayBuilder, ObjectBuilder, OneOfBuilder, Schema, Type};

    // JSON viết tay cho ra đúng schema mà builder của utoipa dựng (tài liệu không đổi khi module chuyển).
    #[test]
    fn json_cho_cung_schema_nhu_builder() {
        let of = |kind: Type| ObjectBuilder::new().schema_type(kind).build();
        let built: Schema = OneOfBuilder::new()
            .item(of(Type::String))
            .item(of(Type::Number))
            .item(ArrayBuilder::new().items(of(Type::String)).build())
            .item(of(Type::Boolean))
            .description(Some("A string or more."))
            .build()
            .into();
        let written: RefOr<Schema> = JsonSchema::new(serde_json::json!({
            "oneOf": [
                {"type": "string"},
                {"type": "number"},
                {"type": "array", "items": {"type": "string"}},
                {"type": "boolean"},
            ],
            "description": "A string or more.",
        }))
        .into();
        assert_eq!(
            serde_json::to_value(&written).unwrap(),
            serde_json::to_value(RefOr::T(built)).unwrap()
        );
    }

    #[test]
    fn json_sai_thanh_schema_rong() {
        let written: RefOr<Schema> = JsonSchema::new(serde_json::json!({"oneOf": 5})).into();
        assert!(matches!(written, RefOr::T(Schema::Object(_))));
    }
}
