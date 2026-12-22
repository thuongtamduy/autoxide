// Bảng những gì `Routes` đánh dấu theo từng endpoint: header `no_store` / `no_index`, trần thân request
// (`Routes::body_limit`, lớp `body_limit` đọc), và "chạy cả khi khách chỉ đọc" (`Routes::allowed_while_read_only`).
//
// `Cache-Control: no-store` / `X-Robots-Tag: noindex` của `Routes::no_store` / `Routes::no_index` cho MỌI response
// của route đã đánh dấu, kể cả response không tới được route: gate của kernel từ chối, giới hạn request, thân quá lớn,
// idempotency phát lại. Lớp ngoài cùng gắn bằng `Router::layer`, chạy sau khi axum đã chọn route, nên tra bảng theo
// `MatchedPath` như `body_limit`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{MatchedPath, Request};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::Response;
use utoipa::openapi::path::Paths;

use super::endpoint::{documented_methods, nested_path};

/// What one endpoint asks the outer layers for: headers on all its responses, its own request body limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RouteMarks {
    pub(crate) no_store: bool,
    pub(crate) no_index: bool,
    /// Largest request body in bytes; `None`: the shared limit.
    pub(crate) body_limit: Option<usize>,
    /// Runs while the tenant is read-only, by its status or by its plan.
    pub(crate) while_read_only: bool,
}

impl RouteMarks {
    pub(crate) fn add(&mut self, other: RouteMarks) {
        self.no_store |= other.no_store;
        self.no_index |= other.no_index;
        self.while_read_only |= other.while_read_only;
        // Lần gọi sau thắng: `body_limit` đặt lại trần của mọi route đã thêm tới lúc đó.
        self.body_limit = other.body_limit.or(self.body_limit);
    }

    pub(crate) fn apply(self, headers: &mut HeaderMap) {
        if self.no_store {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
        if self.no_index {
            let name = HeaderName::from_static("x-robots-tag");
            headers.insert(name, HeaderValue::from_static("noindex"));
        }
    }
}

/// The marks of a set of routes, by (documented path, method).
pub(crate) type RouteMarkTable = HashMap<(String, Method), RouteMarks>;

/// Which routes carry marks: by (path pattern axum matches, documented method).
#[derive(Debug, Default)]
pub(super) struct Marked {
    // Cả method KHÔNG đánh dấu cũng vào bảng: module khai riêng `HEAD` không được mượn mark của `GET`.
    routes: HashMap<(String, Method), RouteMarks>,
}

impl Marked {
    /// Adds every documented endpoint of one set of routes (a module's, or the root ones), served under `prefix`, with
    /// its marks (none for most).
    pub(super) fn add(&mut self, prefix: &str, paths: &Paths, marks: &RouteMarkTable) {
        for (child, item) in &paths.paths {
            let path = nested_path(prefix, child);
            for method in documented_methods(item) {
                let mark = marks.get(&(child.clone(), method.clone())).copied().unwrap_or_default();
                // `""` và `"/"` của một module là cùng một đường đầy đủ: gộp, không đè.
                self.routes.entry((path.clone(), method)).or_default().add(mark);
            }
        }
    }

    /// Whether any route is marked to run while the tenant is read-only.
    pub(super) fn any_while_read_only(&self) -> bool {
        self.routes.values().any(|mark| mark.while_read_only)
    }

    /// The marks of the route axum matched for `request`.
    pub(super) fn of(&self, request: &Request) -> Option<RouteMarks> {
        let matched = request.extensions().get::<MatchedPath>()?;
        self.find(request.method(), matched.as_str())
    }

    fn find(&self, method: &Method, path: &str) -> Option<RouteMarks> {
        let of = |method: &Method| self.routes.get(&(path.to_owned(), method.clone())).copied();
        // axum trả `HEAD` bằng route `GET`.
        of(method).or_else(|| (method == Method::HEAD).then(|| of(&Method::GET))?)
    }
}

pub(super) async fn apply(marked: Arc<Marked>, request: Request, next: Next) -> Response {
    let mark = marked.of(&request);
    let mut response = next.run(request).await;
    if let Some(mark) = mark {
        mark.apply(response.headers_mut());
    }
    response
}

/// Module layer, outside every layer that looks at the request's tenant: puts [`AllowedWhileReadOnly`] on a request to
/// a route marked with `Routes::allowed_while_read_only`. The one place the mark is applied; the tenant's status
/// (`tenancy::ensure_writable`) and its plan (`entitlement::gate`) both read it from the request.
//
// Lớp của module (không phải lớp ngoài cùng của app): lệnh GraphQL và lệnh trong lô đồng bộ chạy thẳng router của module.
pub(super) async fn allow_while_read_only(
    marked: Arc<Marked>,
    mut request: Request,
    next: Next,
) -> Response {
    if marked.of(&request).is_some_and(|mark| mark.while_read_only) {
        request.extensions_mut().insert(crate::tenancy::AllowedWhileReadOnly);
    }
    next.run(request).await
}
