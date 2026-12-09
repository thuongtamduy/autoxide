//! The shared permission check of the HTTP layer: before any extractor of the
//! handler (JSON body, `If-Match`, parameters) and before the service looks a record up, the caller must have at
//! least one permission listed in the operation's `x-permissions` — otherwise 403 `permission_denied`. A caller
//! without access does not learn which endpoints need an `ETag`, which fields are wrong or which records exist.
//!
//! The only source is the module's OpenAPI document (like `approvals::rules`): `x-permissions: []` (any signed-in
//! user) needs only a signed-in caller — enforced here even when the handler does not take a `Principal` — and public
//! operations (no `x-permissions`) pass. The layer only checks "has the permission at some unit"; scope, records and
//! step-up are still checked by the service. Every guarded operation needs a signed-in caller, so a caller that
//! cannot be authenticated gets the authentication error here (401), before any extractor of the handler.
//! A route that does not declare its own `HEAD` answers `HEAD` with its `GET` handler (axum), so `HEAD` is guarded
//! like that `GET`; a declared `HEAD` follows its own `x-permissions` (none listed: not guarded).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{FromRequestParts, MatchedPath, Request};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use utoipa::openapi::OpenApi;

use crate::access::{Principal, Realm};

/// One guarded operation: permission names (one of them is enough), and whether end-user accounts pass
/// (`x-end-users: true`: an end-user account has no permissions; the service decides what it may do).
#[derive(Debug)]
struct Guard {
    permissions: Vec<String>,
    end_users: bool,
    /// `POST` that must carry `Idempotency-Key` (see [`key_required`]).
    key_required: bool,
}

/// A method of a path and its guard (`None`: a declared `HEAD` with no permission).
type MethodGuard = (Method, Option<Arc<Guard>>);

/// Full path template → its methods: a guard, or `None` for a declared `HEAD` that lists no permission (so it does not
/// fall back to the `GET` rule). Looked up once per request by the matched path: a map, not a scan over
/// every operation of the module; the guard is shared (`Arc`), nothing is copied per request.
#[derive(Debug, Default)]
pub(super) struct Rules {
    operations: HashMap<String, Vec<MethodGuard>>,
}

impl Rules {
    pub(super) fn is_empty(&self) -> bool {
        !self.operations.values().flatten().any(|(_, guard)| guard.is_some())
    }

    fn find(&self, method: &Method, path: &str) -> Option<Arc<Guard>> {
        let methods = self.operations.get(path)?;
        let exact = |wanted: &Method| {
            methods.iter().find(|(known, _)| known == wanted).map(|(_, guard)| guard.clone())
        };
        match exact(method) {
            Some(guard) => guard,
            // axum chạy handler `get` cho `HEAD` (bỏ thân trả lời) khi route không khai `head` riêng → kiểm như `GET`.
            None if method == Method::HEAD => exact(&Method::GET).flatten(),
            None => None,
        }
    }
}

/// Whether `operation` (one this layer guards: it lists `x-permissions`) with `method` must carry `Idempotency-Key`:
/// every `POST` (the one method that is not idempotent, RFC 9110 §9.2.2), unless the operation declares the header
/// itself — then its module decides (e.g. checkout answers its own `428`). Public operations (SCIM, OAuth,
/// webhooks, public forms) are not guarded and keep the key optional. `PUT` and `DELETE` are idempotent by
/// definition, `PATCH` here sets fields (and takes `If-Match`): the key stays optional for them.
//
// Thiếu key mà gọi lại sau khi mất response là tạo hai bản ghi / trừ tiền hai lần: bắt buộc thì client (SDK, agent)
// không quên được. Cùng điều kiện với tham số `Idempotency-Key` bắt buộc mà `openapi::finish` ghi vào tài liệu.
pub(super) fn key_required(method: &str, operation: &utoipa::openapi::path::Operation) -> bool {
    // Chỉ thao tác lớp này canh (`x-permissions`): endpoint công khai (kể cả công khai mà nhận đăng nhập tuỳ chọn,
    // SCIM, OAuth, webhook) đứng ngoài — tài liệu và lúc chạy dùng chung điều kiện này.
    let guarded = operation
        .extensions
        .as_ref()
        .is_some_and(|extensions| extensions.contains_key("x-permissions"));
    guarded
        && method.eq_ignore_ascii_case("post")
        && !operation.parameters.iter().flatten().any(|parameter| {
            matches!(parameter, utoipa::openapi::RefOr::T(parameter)
                if parameter.parameter_in == utoipa::openapi::path::ParameterIn::Header
                    && parameter.name.eq_ignore_ascii_case(super::idempotency::IDEMPOTENCY_KEY.as_str()))
        })
}

/// Operations of module `module` (full path `/api/v1/<module>…`) that list at least one permission.
/// `idempotency`: the app stores idempotency keys, so a signed-in `POST` must send one ([`key_required`]).
pub(super) fn rules(module: &str, openapi: &OpenApi, idempotency: bool) -> Rules {
    let mut operations: HashMap<String, Vec<MethodGuard>> = HashMap::new();
    for (path, item) in &openapi.paths.paths {
        let methods = [
            (Method::GET, item.get.as_ref()),
            (Method::POST, item.post.as_ref()),
            (Method::PUT, item.put.as_ref()),
            (Method::PATCH, item.patch.as_ref()),
            (Method::DELETE, item.delete.as_ref()),
            (Method::HEAD, item.head.as_ref()),
            // `#[endpoint]` nhận cả `options` và `trace`: gate phủ mọi method mà tài liệu khai.
            (Method::OPTIONS, item.options.as_ref()),
            (Method::TRACE, item.trace.as_ref()),
        ];
        for (method, operation) in methods {
            let Some(operation) = operation else { continue };
            // `None`: operation không khai `x-permissions` (công khai). `Some([])`: chỉ cần đăng nhập (`signed_in`).
            let declared = operation
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.get("x-permissions"))
                .and_then(|value| value.as_array());
            let permissions: Vec<String> = declared
                .into_iter()
                .flatten()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect();
            // Đường gốc của module là `/` trong tài liệu của nó, `/api/v1/<module>` sau khi ghép (không có `/` cuối).
            let tail = if path == "/" { "" } else { path.as_str() };
            let full = format!("{}/{module}{tail}", super::API_PREFIX);
            if declared.is_none() {
                // `HEAD` khai riêng mà không nêu permission: ghi lại để nó không mượn quy tắc của `GET`.
                if method == Method::HEAD {
                    operations.entry(full).or_default().push((method, None));
                }
                continue;
            }
            let end_users = operation
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.get("x-end-users"))
                .is_some_and(|value| value == true);
            let key_required = idempotency && key_required(method.as_str(), operation);
            let guard = Arc::new(Guard { permissions, end_users, key_required });
            operations.entry(full).or_default().push((method, Some(guard)));
        }
    }
    Rules { operations }
}

/// The layer (see the top of the file).
pub(super) async fn gate(rules: Arc<Rules>, request: Request, next: Next) -> Response {
    let Some(guard) = request
        .extensions()
        .get::<MatchedPath>()
        .and_then(|matched| rules.find(request.method(), matched.as_str()))
    else {
        return next.run(request).await;
    };
    let (mut parts, body) = request.into_parts();
    // Xác thực một lần; kết quả được giữ trong `extensions`, extractor `Principal` của handler dùng lại. Operation có
    // permission luôn cần đăng nhập: xác thực hỏng thì trả lỗi ngay, không để extractor khác của handler (thân, header)
    // trả lời trước cho người ẩn danh, và không xác thực (đếm giới hạn API key) lần thứ hai.
    let principal = match Principal::from_request_parts(&mut parts, &()).await {
        Ok(principal) => principal,
        Err(error) => return error.into_response(),
    };
    // `x-permissions: []` (`signed_in`): đăng nhập là đủ — kernel bảo đảm, kể cả khi handler không nhận `Principal`.
    if !guard.permissions.is_empty()
        && !(guard.end_users && principal.realm() == Realm::EndUser)
        && let Err(error) = principal.require_any_named(&guard.permissions)
    {
        return error.into_response();
    }
    // Sau permission: người không có quyền không cần biết thao tác đòi key.
    if guard.key_required && !parts.headers.contains_key(super::idempotency::IDEMPOTENCY_KEY) {
        return key_missing().into_response();
    }
    next.run(Request::from_parts(parts, body)).await
}

/// `400 idempotency_key_required` (the IETF `Idempotency-Key` draft: a missing required key is a `400`).
fn key_missing() -> crate::error::Error {
    crate::error::Error::bad_request(
        "idempotency_key_required",
        "This request needs an `Idempotency-Key` header: send a new random UUID with each new \
         request, and the same one when you retry it.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(name: &str) -> Option<Arc<Guard>> {
        Some(Arc::new(Guard {
            permissions: vec![name.to_owned()],
            end_users: false,
            key_required: false,
        }))
    }

    fn names(guard: Option<Arc<Guard>>) -> Option<Vec<String>> {
        guard.map(|guard| guard.permissions.clone())
    }

    #[test]
    fn head_theo_khai_bao_rieng_hay_muon_get() {
        let mut operations = HashMap::new();
        // Không khai `head`: `HEAD` mượn quy tắc của `GET`.
        operations.insert("/api/v1/m/items".to_owned(), vec![(Method::GET, guard("m.read"))]);
        // Khai `head` riêng có permission: theo nó.
        operations.insert(
            "/api/v1/m/files".to_owned(),
            vec![(Method::GET, guard("m.read")), (Method::HEAD, guard("m.peek"))],
        );
        // Khai `head` riêng KHÔNG có permission (công khai): không mượn `GET`.
        operations.insert(
            "/api/v1/m/public".to_owned(),
            vec![(Method::GET, guard("m.read")), (Method::HEAD, None)],
        );
        let rules = Rules { operations };
        let read = Some(vec!["m.read".to_owned()]);
        assert_eq!(names(rules.find(&Method::HEAD, "/api/v1/m/items")), read);
        assert_eq!(
            names(rules.find(&Method::HEAD, "/api/v1/m/files")),
            Some(vec!["m.peek".to_owned()])
        );
        assert_eq!(names(rules.find(&Method::HEAD, "/api/v1/m/public")), None);
        assert_eq!(names(rules.find(&Method::GET, "/api/v1/m/public")), read);
        assert_eq!(names(rules.find(&Method::POST, "/api/v1/m/items")), None);
        assert!(!rules.is_empty());
        let only_public =
            Rules { operations: HashMap::from([("/x".to_owned(), vec![(Method::HEAD, None)])]) };
        assert!(only_public.is_empty());
    }
}
