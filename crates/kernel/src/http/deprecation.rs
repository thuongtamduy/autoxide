//! Deprecated endpoints: declared by modules, marked by the kernel in OpenAPI, with standard headers attached
//! to every response - `Deprecation` (RFC 9745), `Sunset` (RFC 8594), `Link` to the replacement
//! endpoint (`rel="successor-version"`). Clients (and AI agents) learn early so they can migrate.
//!
//! Deprecated MCP tools are declared in the same place, with [`Deprecation::tool`] (D-240): the HTTP layer
//! ignores them; `Modules::tools` attaches them to the tool, and `tools/list` and the tool's result tell the
//! agent.

use crate::time::Date;
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{MatchedPath, Request};
use axum::http::{HeaderName, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::Response;
use utoipa::openapi::OpenApi;
use utoipa::openapi::path::Operation;

use super::API_PREFIX;

/// An endpoint about to be removed, declared by a module (`Module::deprecations`).
///
/// ```
/// use autoxide_kernel::http::Deprecation;
///
/// let deprecation = Deprecation::get("/{id}", "2026-11-01")
///     .sunset("2027-05-01")
///     .successor("/api/v2/notes/{id}");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deprecation {
    pub method: Method,
    /// Path within the module, as when declaring the route (`/`, `/{id}`).
    pub path: &'static str,
    /// Date the deprecation started, `YYYY-MM-DD` (UTC).
    pub since: &'static str,
    /// Date the endpoint is removed for good, `YYYY-MM-DD` (UTC), if decided.
    pub sunset: Option<&'static str>,
    /// The replacement endpoint, if any (a path or URL). For a tool: the short name of the replacement tool.
    pub successor: Option<&'static str>,
    /// Short name of the deprecated MCP tool (declared with [`Deprecation::tool`]); when set, `method`
    /// and `path` are unused.
    pub tool: Option<&'static str>,
}

impl Deprecation {
    /// `method path` deprecated since date `since`. Old path: use [`get`](Self::get), [`post`](Self::post),
    /// [`put`](Self::put), [`patch`](Self::patch) or [`delete`](Self::delete), which do not name the `http`
    /// crate's `Method` (D-20261127-transition-paths).
    pub fn new(method: Method, path: &'static str, since: &'static str) -> Self {
        Deprecation { method, path, since, sunset: None, successor: None, tool: None }
    }

    /// `GET path` (path within the module, as when declaring the route) deprecated since date `since`.
    pub fn get(path: &'static str, since: &'static str) -> Self {
        Deprecation::new(Method::GET, path, since)
    }

    /// `POST path` deprecated since date `since`.
    pub fn post(path: &'static str, since: &'static str) -> Self {
        Deprecation::new(Method::POST, path, since)
    }

    /// `PUT path` deprecated since date `since`.
    pub fn put(path: &'static str, since: &'static str) -> Self {
        Deprecation::new(Method::PUT, path, since)
    }

    /// `PATCH path` deprecated since date `since`.
    pub fn patch(path: &'static str, since: &'static str) -> Self {
        Deprecation::new(Method::PATCH, path, since)
    }

    /// `DELETE path` deprecated since date `since`.
    pub fn delete(path: &'static str, since: &'static str) -> Self {
        Deprecation::new(Method::DELETE, path, since)
    }

    /// MCP tool `name` (short name, as in `Module::tools`) deprecated since date `since`. A breaking change
    /// to a tool means creating a new tool (e.g. `create_draft_v2`); the old tool keeps working as before
    /// until the sunset date:
    ///
    /// ```
    /// use autoxide_kernel::http::Deprecation;
    ///
    /// let deprecation = Deprecation::tool("create_draft", "2026-12-01")
    ///     .sunset("2027-06-01")
    ///     .successor("create_draft_v2");
    /// ```
    pub fn tool(name: &'static str, since: &'static str) -> Self {
        Deprecation {
            method: Method::POST,
            path: "",
            since,
            sunset: None,
            successor: None,
            tool: Some(name),
        }
    }

    /// Whether this declaration is for an MCP tool (not an endpoint).
    pub const fn is_tool(&self) -> bool {
        self.tool.is_some()
    }

    pub fn sunset(mut self, date: &'static str) -> Self {
        self.sunset = Some(date);
        self
    }

    pub fn successor(mut self, path: &'static str) -> Self {
        self.successor = Some(path);
        self
    }

    /// The problems of this declaration (wrongly formatted date, sunset before since...).
    pub fn problems(&self, module: &str) -> Vec<String> {
        let mut problems = Vec::new();
        let endpoint = match self.tool {
            Some(tool) => format!("tool `{tool}` of module `{module}`"),
            None => format!("{} {} of module `{module}`", self.method, self.path),
        };
        let since = parse_date(self.since);
        if since.is_none() {
            problems.push(format!("deprecation of {endpoint}: `since` must be a YYYY-MM-DD date"));
        }
        if let Some(sunset) = self.sunset {
            match (since, parse_date(sunset)) {
                (_, None) => problems
                    .push(format!("deprecation of {endpoint}: `sunset` must be a YYYY-MM-DD date")),
                (Some(since), Some(sunset)) if sunset <= since => problems
                    .push(format!("deprecation of {endpoint}: `sunset` must come after `since`")),
                _ => {}
            }
        }
        if self.tool.is_none() && !self.path.starts_with('/') {
            problems.push(format!("deprecation of {endpoint}: the path must start with `/`"));
        }
        problems
    }
}

fn parse_date(text: &str) -> Option<Date> {
    Date::parse_from_str(text, "%Y-%m-%d").ok()
}

/// The headers of a deprecated endpoint, built once in advance.
struct Headers {
    deprecation: HeaderValue,
    sunset: Option<HeaderValue>,
    link: Option<HeaderValue>,
}

/// Lookup table (method, full path pattern) -> headers.
pub(super) struct Table(HashMap<(Method, String), Headers>);

/// Marks `deprecated` in the documentation and builds the header lookup table. A declaration that matches
/// no endpoint is logged as an error (the module's tests should catch it first).
pub(super) fn apply(openapi: &mut OpenApi, deprecations: &[(&'static str, Deprecation)]) -> Table {
    let mut table = HashMap::new();
    for (module, deprecation) in
        deprecations.iter().filter(|(_, deprecation)| !deprecation.is_tool())
    {
        let suffix = if deprecation.path == "/" { "" } else { deprecation.path };
        let path = format!("{API_PREFIX}/{module}{suffix}");
        let (Some(since), sunset) =
            (parse_date(deprecation.since), deprecation.sunset.and_then(parse_date))
        else {
            continue; // `Modules::new` đã từ chối khai báo sai.
        };
        let Some(operation) = operation_mut(openapi, &path, &deprecation.method) else {
            tracing::error!(
                module,
                method = %deprecation.method,
                path,
                "a deprecation names an endpoint that does not exist"
            );
            continue;
        };
        operation.deprecated = Some(utoipa::openapi::Deprecated::True);
        let mut note = format!("\n\n**Deprecated** since {since}.");
        if let Some(sunset) = sunset {
            note.push_str(&format!(" It will be removed on {sunset}."));
        }
        if let Some(successor) = deprecation.successor {
            note.push_str(&format!(" Use `{successor}` instead."));
        }
        operation.description =
            Some(format!("{}{note}", operation.description.clone().unwrap_or_default()));
        // Ngày gỡ đọc được bằng máy, cho `cargo xtask api-diff` (đặc tả 31 A1). Một khoá duy nhất:
        // `Extensions` của utoipa là `HashMap`, nhiều khoá thì thứ tự trong `openapi.json` đổi
        // giữa các lần sinh.
        if let Some(sunset) = sunset {
            operation
                .extensions
                .get_or_insert_with(Default::default)
                .insert("x-sunset".to_owned(), serde_json::Value::String(sunset.to_string()));
        }

        let midnight = |date: Date| date.start_of_day_utc();
        let headers = Headers {
            deprecation: header(&format!("@{}", midnight(since).as_unix_seconds())),
            sunset: sunset.map(|date| {
                header(&midnight(date).format("%a, %d %b %Y %H:%M:%S GMT").to_string())
            }),
            link: deprecation
                .successor
                .map(|successor| header(&format!("<{successor}>; rel=\"successor-version\""))),
        };
        table.insert((deprecation.method.clone(), path), headers);
    }
    Table(table)
}

fn header(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// The sentence attached to the description of every operation and MCP tool belonging to an experimental
/// module.
pub(crate) const EXPERIMENTAL_NOTE: &str = "**Experimental**: this belongs to an experimental \
     module; it may change between releases, breaking changes included (see the changelog).";

/// Marks every operation of the experimental modules `modules` (step 70 P3): the extension
/// `x-stability: experimental` for machines, one sentence in the description for people. An operation without
/// `x-stability` belongs to an official module.
pub(super) fn mark_experimental(openapi: &mut OpenApi, modules: &[&'static str]) {
    for (path, item) in &mut openapi.paths.paths {
        let owner = path
            .strip_prefix(super::API_PREFIX)
            .and_then(|rest| rest.strip_prefix('/'))
            .and_then(|rest| rest.split('/').next());
        if !owner.is_some_and(|owner| modules.contains(&owner)) {
            continue;
        }
        let operations =
            [&mut item.get, &mut item.post, &mut item.put, &mut item.patch, &mut item.delete];
        for operation in operations.into_iter().flatten() {
            operation
                .extensions
                .get_or_insert_with(Default::default)
                .insert("x-stability".to_owned(), serde_json::Value::String("experimental".into()));
            let description = operation.description.take().unwrap_or_default();
            operation.description = Some(if description.is_empty() {
                EXPERIMENTAL_NOTE.to_owned()
            } else {
                format!("{description}\n\n{EXPERIMENTAL_NOTE}")
            });
        }
    }
}

fn operation_mut<'a>(
    openapi: &'a mut OpenApi,
    path: &str,
    method: &Method,
) -> Option<&'a mut Operation> {
    let item = openapi.paths.paths.get_mut(path)?;
    match *method {
        Method::GET => item.get.as_mut(),
        Method::POST => item.post.as_mut(),
        Method::PUT => item.put.as_mut(),
        Method::PATCH => item.patch.as_mut(),
        Method::DELETE => item.delete.as_mut(),
        _ => None,
    }
}

/// HTTP layer: attaches headers to the response of a deprecated endpoint, and counts the calls.
pub(super) async fn mark(table: Arc<Table>, request: Request, next: Next) -> Response {
    let key = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| (request.method().clone(), matched.as_str().to_owned()));
    let mut response = next.run(request).await;
    if let Some(key) = key
        && let Some(headers) = table.0.get(&key)
    {
        metrics::counter!("http_deprecated_requests_total", "route" => key.1.clone()).increment(1);
        let values = response.headers_mut();
        values.insert(HeaderName::from_static("deprecation"), headers.deprecation.clone());
        if let Some(sunset) = &headers.sunset {
            values.insert(HeaderName::from_static("sunset"), sunset.clone());
        }
        if let Some(link) = &headers.link {
            values.append(axum::http::header::LINK, link.clone());
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ham_theo_method_bang_new_voi_method_do() {
        assert_eq!(
            Deprecation::get("/a", "2026-01-01"),
            Deprecation::new(Method::GET, "/a", "2026-01-01")
        );
        assert_eq!(
            Deprecation::post("/a", "2026-01-01"),
            Deprecation::new(Method::POST, "/a", "2026-01-01")
        );
        assert_eq!(
            Deprecation::put("/a", "2026-01-01"),
            Deprecation::new(Method::PUT, "/a", "2026-01-01")
        );
        assert_eq!(
            Deprecation::patch("/a", "2026-01-01"),
            Deprecation::new(Method::PATCH, "/a", "2026-01-01")
        );
        assert_eq!(
            Deprecation::delete("/a", "2026-01-01"),
            Deprecation::new(Method::DELETE, "/a", "2026-01-01")
        );
    }
}
