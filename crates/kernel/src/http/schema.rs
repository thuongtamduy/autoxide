//! [`Schema`]: "this type has an OpenAPI / JSON Schema description", as a kernel trait, so a generic kernel function
//! (`Tool::new`, `Routes::webhook`, `ClientConfig::new`…) can ask for it without naming the documentation library.

/// A type with an OpenAPI schema: every type with `#[derive(Schema)]`, the kernel's response types, and the common
/// types (`String`, numbers, `bool`, `Vec<T>`, `Option<T>`, `Uuid`, `serde_json::Value`…). Not implemented by
/// hand: `#[derive(Schema)]` gives it.
///
/// ```
/// use autoxide_kernel::http::Schema;
///
/// #[derive(Schema)]
/// struct Note {
///     title: String,
/// }
///
/// fn described<T: Schema>() {}
/// described::<Note>();
/// described::<Vec<String>>();
/// ```
pub trait Schema {
    // Kiểu mang mô tả thật (luôn là chính kiểu đó): kernel đọc schema qua đây. Ẩn khỏi tài liệu nên trait không nhắc
    // tên thư viện sinh tài liệu trong hợp đồng; đổi thư viện chỉ đổi dòng này và blanket impl dưới.
    #[doc(hidden)]
    type __Described: utoipa::ToSchema;
}

// Mọi kiểu mà thư viện sinh tài liệu mô tả được (derive `Schema` sinh `impl` của nó) đều là `Schema`: một nguồn
// duy nhất, không cài tay.
impl<T: utoipa::ToSchema> Schema for T {
    type __Described = T;
}
