//! The shared check of query parameters: a request to an operation of a module that sends a query parameter the
//! operation does not declare in its OpenAPI document gets `400 unknown_query_parameter`, naming the unknown
//! parameters and the ones the operation accepts. An agent (or a person) who misspells a filter (`stauts=open`)
//! learns it at once instead of reading the whole, unfiltered list as if it were filtered.
//!
//! The only source is the module's OpenAPI document (like the permission layer): every `Query<T>` of a handler is
//! described there (`params(…)` / `IntoParams`), so the check holds for every endpoint without a line in the
//! handler, also for a GraphQL field (it runs the REST route in process) and a command of a sync batch.
//!
//! Exception, on purpose: public operations (no `x-permissions`: OAuth, SCIM, inbound webhooks, provider
//! callbacks, public forms) are not checked. They follow other standards or receive calls from systems we do not
//! write, which add their own parameters (RFC 6749 §3.1: the authorization server MUST ignore unrecognized request
//! parameters); refusing those would break the integration, not help a caller.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{MatchedPath, Request};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use utoipa::openapi::path::{Operation, Parameter, ParameterIn};
use utoipa::openapi::{OpenApi, RefOr};

use crate::error::{Error, FieldError};

/// The query parameter names an operation accepts (sorted, for the message).
type Accepted = Arc<[String]>;

/// A method of a path and the names it accepts (`None`: a declared `HEAD` that is public, so not checked and not
/// borrowing the `GET` rule — like the permission layer).
type MethodRule = (Method, Option<Accepted>);

/// Full path template → its methods. Looked up once per request by the matched path.
#[derive(Debug, Default)]
pub(super) struct Rules {
    operations: HashMap<String, Vec<MethodRule>>,
}

impl Rules {
    pub(super) fn is_empty(&self) -> bool {
        !self.operations.values().flatten().any(|(_, accepted)| accepted.is_some())
    }

    fn find(&self, method: &Method, path: &str) -> Option<&Accepted> {
        let methods = self.operations.get(path)?;
        let exact = |wanted: &Method| {
            methods.iter().find(|(known, _)| known == wanted).map(|(_, accepted)| accepted.as_ref())
        };
        match exact(method) {
            Some(accepted) => accepted,
            // axum chạy handler `get` cho `HEAD` khi route không khai `head` riêng: cùng tham số như `GET`.
            None if method == Method::HEAD => exact(&Method::GET).flatten(),
            None => None,
        }
    }
}

/// The checked operations of module `module` (full path `/api/v1/<module>…`): those that list `x-permissions`.
pub(super) fn rules(module: &str, openapi: &OpenApi) -> Rules {
    let mut operations: HashMap<String, Vec<MethodRule>> = HashMap::new();
    let components = openapi.components.as_ref().map(|components| &components.parameters);
    for (path, item) in &openapi.paths.paths {
        let methods = [
            (Method::GET, item.get.as_ref()),
            (Method::POST, item.post.as_ref()),
            (Method::PUT, item.put.as_ref()),
            (Method::PATCH, item.patch.as_ref()),
            (Method::DELETE, item.delete.as_ref()),
            (Method::HEAD, item.head.as_ref()),
            (Method::OPTIONS, item.options.as_ref()),
            (Method::TRACE, item.trace.as_ref()),
        ];
        for (method, operation) in methods {
            let Some(operation) = operation else { continue };
            let tail = if path == "/" { "" } else { path.as_str() };
            let full = format!("{}/{module}{tail}", super::API_PREFIX);
            if !guarded(operation) {
                // `HEAD` công khai khai riêng: ghi lại để nó không mượn quy tắc của `GET`.
                if method == Method::HEAD {
                    operations.entry(full).or_default().push((method, None));
                }
                continue;
            }
            // Tham số khai ở cấp path dùng chung cho mọi method của path đó (OpenAPI 3.1 §4.8.9).
            let declared =
                item.parameters.iter().flatten().chain(operation.parameters.iter().flatten());
            let mut accepted = Vec::new();
            let mut unresolved = false;
            for parameter in declared {
                match resolve(parameter, components) {
                    Some(parameter) if parameter.parameter_in == ParameterIn::Query => {
                        accepted.push(parameter.name.clone());
                    }
                    Some(_) => {}
                    // `$ref` không tìm được: không biết tên → không kiểm thao tác này, thà để lọt hơn chặn nhầm.
                    None => unresolved = true,
                }
            }
            if unresolved {
                continue;
            }
            accepted.sort();
            accepted.dedup();
            operations.entry(full).or_default().push((method, Some(accepted.into())));
        }
    }
    Rules { operations }
}

/// The operation lists `x-permissions` (signed-in API surface; see the top of the file for why public ones are not
/// checked).
fn guarded(operation: &Operation) -> bool {
    operation.extensions.as_ref().is_some_and(|extensions| extensions.contains_key("x-permissions"))
}

fn resolve<'a>(
    parameter: &'a RefOr<Parameter>,
    components: Option<&'a std::collections::BTreeMap<String, RefOr<Parameter>>>,
) -> Option<&'a Parameter> {
    match parameter {
        RefOr::T(parameter) => Some(parameter),
        RefOr::Ref(reference) => {
            let name = reference.ref_location.strip_prefix("#/components/parameters/")?;
            match components?.get(name)? {
                RefOr::T(parameter) => Some(parameter),
                RefOr::Ref(_) => None,
            }
        }
    }
}

/// The layer (see the top of the file).
pub(super) async fn check(rules: Arc<Rules>, request: Request, next: Next) -> Response {
    let unknown = request.uri().query().filter(|query| !query.is_empty()).and_then(|query| {
        let accepted = request
            .extensions()
            .get::<MatchedPath>()
            .and_then(|matched| rules.find(request.method(), matched.as_str()))?;
        let unknown = unknown_names(query, accepted);
        (!unknown.is_empty()).then(|| refusal(&unknown, accepted))
    });
    match unknown {
        Some(error) => error.into_response(),
        None => next.run(request).await,
    }
}

/// The names in `query` that are not in `accepted`, each once, in the order sent.
fn unknown_names(query: &str, accepted: &[String]) -> Vec<String> {
    let mut unknown: Vec<String> = Vec::new();
    for (name, _) in url::form_urlencoded::parse(query.as_bytes()) {
        // `?&limit=5` hay `?=x`: mảnh rỗng không phải tham số nào.
        if name.is_empty() || accepted.iter().any(|known| *known == name) {
            continue;
        }
        let name = shown(&name);
        if !unknown.contains(&name) {
            unknown.push(name);
            // Câu lỗi có độ dài giới hạn: query dài không được chép nguyên vào lỗi và log.
            if unknown.len() == MAX_UNKNOWN {
                break;
            }
        }
    }
    unknown
}

/// At most this many unknown names are reported.
const MAX_UNKNOWN: usize = 10;

/// A name longer than this many characters is cut.
const MAX_NAME_CHARS: usize = 64;

/// The name as it is echoed back: control characters (a decoded `%0A`) replaced by `?`, cut to
/// [`MAX_NAME_CHARS`].
fn shown(name: &str) -> String {
    let mut shown: String =
        name.chars().take(MAX_NAME_CHARS).map(|c| if c.is_control() { '?' } else { c }).collect();
    if name.chars().count() > MAX_NAME_CHARS {
        shown.push('…');
    }
    shown
}

/// `400 unknown_query_parameter`, one entry in `errors` per unknown name.
fn refusal(unknown: &[String], accepted: &[String]) -> Error {
    let quote = |names: &[String]| {
        names.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
    };
    let allowed = if accepted.is_empty() { "(none)".to_owned() } else { quote(accepted) };
    let mut error = Error::bad_request(
        "unknown_query_parameter",
        "Unknown query parameter {unknown}: this endpoint accepts {allowed}. Fix the name (it is not \
         ignored), or see the endpoint in the OpenAPI document.",
    )
    .with_param("unknown", quote(unknown))
    .with_param("allowed", allowed);
    for name in unknown {
        error = error.with_field(FieldError::new(
            name.clone(),
            "unknown",
            "is not a query parameter of this endpoint",
        ));
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn ten_la_duoc_liet_ke_mot_lan_theo_thu_tu_gui() {
        let accepted = names(&["cursor", "limit", "status"]);
        let unknown = unknown_names("stauts=open&limit=5&x=1&stauts=closed&&=y", &accepted);
        assert_eq!(unknown, ["stauts", "x"]);
        assert!(unknown_names("limit=5&status=open", &accepted).is_empty());
        // Tên mã hoá phần trăm được giải mã trước khi so.
        assert!(unknown_names("st%61tus=open", &accepted).is_empty());
    }

    #[test]
    fn loi_neu_ten_la_va_ten_hop_le() {
        let error = refusal(&names(&["stauts"]), &names(&["limit", "status"]));
        assert_eq!(error.code(), "unknown_query_parameter");
        assert!(error.message().contains("`stauts`"), "{}", error.message());
        assert!(error.message().contains("`limit`, `status`"), "{}", error.message());
        assert_eq!(error.fields()[0].field, "stauts");
        let none = refusal(&names(&["q"]), &[]);
        assert!(none.message().contains("(none)"), "{}", none.message());
    }

    #[test]
    fn head_muon_tham_so_cua_get_tru_khi_khai_rieng() {
        let mut operations = HashMap::new();
        operations
            .insert("/a".to_owned(), vec![(Method::GET, Some(Accepted::from(names(&["q"]))))]);
        operations.insert(
            "/b".to_owned(),
            vec![(Method::GET, Some(Accepted::from(names(&["q"])))), (Method::HEAD, None)],
        );
        let rules = Rules { operations };
        assert_eq!(rules.find(&Method::HEAD, "/a").map(|accepted| accepted.len()), Some(1));
        assert!(rules.find(&Method::POST, "/a").is_none());
        // `HEAD` công khai khai riêng: không kiểm, không mượn `GET`.
        assert!(rules.find(&Method::HEAD, "/b").is_none());
    }

    #[test]
    fn ten_la_bi_cat_va_bo_ky_tu_dieu_khien() {
        let long = "x".repeat(200);
        let unknown = unknown_names(&format!("a%0Ab=1&{long}=2"), &[]);
        assert_eq!(unknown[0], "a?b");
        assert_eq!(unknown[1].chars().count(), MAX_NAME_CHARS + 1);
        let many: String = (0..50).map(|index| format!("p{index}=1&")).collect();
        assert_eq!(unknown_names(&many, &[]).len(), MAX_UNKNOWN);
    }
}
