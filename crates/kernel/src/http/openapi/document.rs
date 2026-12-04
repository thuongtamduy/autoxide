//! [`OpenApiDocument`]: the OpenAPI document as a kernel type, so the kernel's stable signatures do not name the
//! library that generates it.

use serde::{Serialize, Serializer};
use utoipa::openapi::OpenApi;

/// An OpenAPI 3.2 document: the whole program's ([`Api::openapi`](crate::http::Api::openapi)) or a test app's. Read it
/// as JSON (`serde_json::to_value(&document)`, the same text `autoxide openapi` writes) and check it with
/// [`lint`](crate::http::lint).
#[derive(Clone, Default, PartialEq)]
pub struct OpenApiDocument(pub(crate) OpenApi);

// Tuần tự hoá y như kiểu bên trong: JSON ra giống hệt trước khi có lớp bọc (`docs/openapi.json` không đổi).
impl Serialize for OpenApiDocument {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

// Tài liệu có thể lớn cả trăm KB: `Debug` chỉ nêu số path, không in cả tài liệu.
impl std::fmt::Debug for OpenApiDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenApiDocument").field("paths", &self.0.paths.paths.len()).finish()
    }
}

impl OpenApiDocument {
    /// Whether the document describes an operation on `path` (as written in the document, `/api/v1/notes/{id}`).
    pub fn has_path(&self, path: &str) -> bool {
        self.0.paths.paths.contains_key(path)
    }

    /// Every path the document describes, in order.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.0.paths.paths.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_giong_het_kieu_ben_trong() {
        let inner: OpenApi = serde_json::from_value(serde_json::json!({
            "openapi": "3.1.0",
            "info": {"title": "t", "version": "1"},
            "paths": {"/a": {"get": {"responses": {}}}},
        }))
        .unwrap();
        let document = OpenApiDocument(inner.clone());
        assert_eq!(serde_json::to_value(&document).unwrap(), serde_json::to_value(&inner).unwrap());
        assert!(document.has_path("/a"));
        assert!(!document.has_path("/b"));
        assert_eq!(document.paths().collect::<Vec<_>>(), ["/a"]);
    }
}
