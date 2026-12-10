//! The OpenAPI / JSON Schema of [`Page`](super::Page).
//!
//! The same schema utoipa derives, with one difference: [`ToSchema::schemas`] also lists the item type `T`
//! itself. utoipa's derive lists only the child types of a generic argument, leaving the caller to register
//! `T` (its endpoint macro does). The result schema of an MCP tool (`outputSchema`) is a standalone document
//! with every type under `$defs`, so it needs `T` listed here.

// Cùng cách với `#[derive(Schema)]` của `autoxide-macros` (`shadow.rs`): một bản sao riêng tư derive của utoipa,
// kiểu thật chuyển tiếp sang nó. `utoipa::__dev::ComposeSchema` là API ẩn của utoipa — test giữ từng byte của
// `docs/openapi.json` phát hiện khi nâng utoipa làm đổi schema.

use std::borrow::Cow;

use utoipa::openapi::RefOr;
use utoipa::openapi::schema::Schema;
use utoipa::{PartialSchema, ToSchema};

use super::{Page, Pagination};

/// One page of a list.
#[derive(ToSchema)]
#[schema(as = Page)]
#[allow(dead_code)] // Chỉ để mô tả: không bao giờ tạo giá trị.
struct Shape<T> {
    /// The items of this page, in the requested order.
    data: Vec<T>,
    pagination: Pagination,
}

impl<T: ToSchema> utoipa::__dev::ComposeSchema for Page<T>
where
    Shape<T>: utoipa::__dev::ComposeSchema,
{
    fn compose(generics: Vec<RefOr<Schema>>) -> RefOr<Schema> {
        <Shape<T> as utoipa::__dev::ComposeSchema>::compose(generics)
    }
}

impl<T: ToSchema> ToSchema for Page<T>
where
    Shape<T>: ToSchema,
{
    fn name() -> Cow<'static, str> {
        <Shape<T> as ToSchema>::name()
    }

    fn schemas(schemas: &mut Vec<(String, RefOr<Schema>)>) {
        <Shape<T> as ToSchema>::schemas(schemas);
        // utoipa tham chiếu tham số generic bằng tên, kể cả kiểu nguyên thuỷ (`Page<String>` trỏ tới `String`):
        // thêm `T` mỗi khi trang tham chiếu tới nó, để mọi `$ref` đều trỏ tới một schema có thật.
        let name = T::name();
        let target = format!("#/components/schemas/{name}");
        let page = serde_json::to_string(&<Page<T> as PartialSchema>::schema()).unwrap_or_default();
        if page.contains(&format!("\"{target}\""))
            && !schemas.iter().any(|(known, _)| *known == name)
        {
            schemas.push((name.into_owned(), T::schema()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row.
    #[derive(ToSchema)]
    #[allow(dead_code)]
    struct Row {
        id: u32,
    }

    #[test]
    fn schema_con_co_ca_kieu_cua_dong() {
        let mut schemas = Vec::new();
        <Page<Row> as ToSchema>::schemas(&mut schemas);
        let names: Vec<&str> = schemas.iter().map(|(name, _)| name.as_str()).collect();
        assert!(names.contains(&"Row"), "{names:?}");
        assert!(names.contains(&"Pagination"), "{names:?}");
    }

    #[test]
    fn kieu_nguyen_thuy_cung_co_schema_de_ref_tro_toi() {
        let mut schemas = Vec::new();
        <Page<String> as ToSchema>::schemas(&mut schemas);
        assert!(schemas.iter().any(|(name, _)| name == "String"));
    }
}
