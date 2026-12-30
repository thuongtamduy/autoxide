//! Commands that need approval when an agent calls them.
//!
//! A module marks a risky command with the OpenAPI extension `x-approval: "agent"` on `#[utoipa::path]`. When
//! the caller is an agent (an API key of kind `agent`), the [`gate`] layer does not let the command run: it
//! records an **approval request** (`kernel_approval_requests`, tenant level) and returns `202` with that
//! request. A person holding every one of the command's permissions the agent holds (at least as widely as the agent:
//! the request keeps the agent's reach) approves or rejects it
//! (`POST /api/v1/kernel/approvals/{id}/approve` | `/reject`, event `kernel.approval_decided`). The
//! request shows the person who decides what the command would do (`details`: every query parameter and body field,
//! secrets masked, never cut; see [`details`]). Once
//! approved, the agent resends **exactly** the same request (same method, path, body, and the same
//! `Idempotency-Key`) with the header `Autoxide-Approval: <id>`; each approval lets the command run once,
//! before the request expires: 24 hours after the agent asked, however late it was approved. No setting changes that.
//!
//! An endpoint that takes `If-Match` makes the agent name the version of the record it read; the version is shown to
//! the person and bound to the approval ([`version`]). If the record changed by the time the approved command runs, it
//! does nothing and answers 412 `kernel.approval_outdated`: the agent reads the record and asks again. An endpoint that
//! also takes `If-None-Match` (it creates the record the first time) lets an agent that saw no record say so with
//! `If-None-Match: *`, bound and shown the same way: a record created meanwhile makes the approval outdated.
//!
//! An approval is used up BEFORE the command runs: a server that dies in between may leave the command undone, never
//! done twice; the agent asks again.
//!
//! A command that is risky only for some bodies says which run at once with `x-approval-unless` (an object of body
//! fields and values, e.g. `{"granted": false}`): a body that is a JSON object holding exactly those values passes; any
//! other body, also one that cannot be read, waits for approval.
//!
//! The idempotency layer does not keep this `202` response (see [`Pending`]): resending the same key after
//! approval runs the command for real. The corresponding MCP tool declares `Tool::requires_approval_for_agent`:
//! an agent calling that tool is refused and pointed to the REST path to ask for approval (MCP cannot do what
//! REST forbids). A tool that declares `Tool::requires_approval_over_mcp` makes every MCP call wait, whoever is signed
//! in, and records the request itself ([`over_mcp`]). Nobody approves through MCP ([`decide`]).

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{FromRequestParts, MatchedPath, Path, Query, Request, State};
use axum::http::{HeaderName, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, Order, Query as SqlQuery};
use serde::{Deserialize, Serialize};
use utoipa::openapi::OpenApi;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{ActorKind, Principal};
use crate::error::{Error, FieldError};
use crate::event::{Actor, EventInfo, Outbox};
use crate::http::ValidJson;
use crate::response::{Data, Problem};
use crate::tenancy::TenantContext;
use sea_orm::sea_query::*;

mod command;
mod decide;
mod details;
mod labels;
mod mention;
mod over_mcp;
mod people;
mod personal;
mod raise;
mod rest;
#[cfg(test)]
mod secret_fields;
mod store;
pub(crate) mod unless;
mod version;
mod who;
mod work;

use decide::{approve, reject};
use details::ApprovalDetails;
pub(crate) use over_mcp::{OverMcp, pending_body};
pub(crate) use people::ApprovalSubjects;
pub(crate) use personal::{CLEAN_APPROVALS, CleanApprovals, WithApprovals, retention_policy};
pub use raise::{NewApproval, decider, raise, withdraw};
pub(crate) use rest::{ApprovalsState, routes, tools};
use store::*;
use who::*;
pub(crate) use work::ApprovalsWork;

const TABLE: &str = "kernel_approval_requests";
/// An approval request lives this many hours.
const LIFETIME_HOURS: i64 = 24;
/// A request body larger than this cannot ask for approval (a risky command does not need a large body).
const MAX_BODY: usize = 1024 * 1024;
/// Header the agent sends back with an approved command.
pub const APPROVAL_HEADER: HeaderName = HeaderName::from_static("autoxide-approval");

/// Event: an approval request was approved or rejected (the agent learns the outcome without polling forever).
pub(crate) const APPROVAL_DECIDED: EventInfo = EventInfo::of::<ApprovalDecided>(
    "A person approved or rejected a command an agent asked to run.",
)
// Lý do là chữ tự do, có thể nêu người: audit giữ nhiều năm nên chỉ giữ mã băm; bản đọc được nằm ở yêu cầu (30 ngày).
.hashed(&["reason"]);

/// Payload of `kernel.approval_decided`. A module that raised a request ([`raise`]) subscribes to the event and acts
/// on the requests of its own `kind`.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[non_exhaustive]
pub struct ApprovalDecided {
    /// The request.
    pub approval_id: Uuid,
    /// `approved` or `rejected`.
    pub status: String,
    /// Who asked.
    pub requested_by: Uuid,
    /// The module's kind of request; `None` for a command an AI agent asked to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The module's record the request is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Who decided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<Uuid>,
    /// Why it was rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl crate::event::Event for ApprovalDecided {
    const NAME: &'static str = "kernel.approval_decided";
}

/// Marker on the 202 response: the idempotency layer does not keep it, so the agent can resend the same key
/// after approval.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pending(pub(crate) Uuid);

/// Marker on a refusal of the gate itself, or a 403 or 404 of an approved command: it did nothing, and the same request may well
/// be accepted later (the approval was still waiting; someone else approves). The idempotency layer does not keep it.
#[derive(Debug, Clone, Copy)]
struct Refused;

/// The gate answered `response` without the command doing anything: the idempotency layer keeps nothing for its key.
pub(crate) fn did_not_run(response: &Response) -> bool {
    let extensions = response.extensions();
    extensions.get::<Pending>().is_some() || extensions.get::<Refused>().is_some()
}

/// Whether `error` says the approval step stopped a command, waiting for a person or refused: it did not run.
pub(crate) fn stopped_by(error: &Error) -> bool {
    error.code() == "approval_required" || error.code().starts_with("kernel.approval_")
}

/// The approval request the header `Autoxide-Approval` names, if it is an id.
fn named_in(headers: &axum::http::HeaderMap) -> Option<Uuid> {
    headers.get(&APPROVAL_HEADER)?.to_str().ok()?.trim().parse::<Uuid>().ok()
}

/// A module's command that needs approval when an agent calls it.
#[derive(Debug, Clone)]
struct Command {
    method: Method,
    /// Full path template, `/api/v1/<module>/…`.
    path: String,
    permissions: Vec<String>,
    /// Which preconditions the endpoint takes: an agent must name the version of the record (see [`version`]).
    takes: version::Takes,
    /// What the request schema says about the body's fields (secrets, declared names), for the details.
    schema: details::BodySchema,
    /// `x-approval-unless`: a body with exactly these values runs at once (empty: every body waits).
    unless: serde_json::Map<String, serde_json::Value>,
}

/// The commands that need approval when an agent calls them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    commands: Vec<Command>,
    /// Permission catalog of every module: which permissions are scoped, when narrowing a resent command.
    catalog: Option<crate::access::PermissionCatalog>,
}

impl Rules {
    pub(crate) fn with_catalog(
        mut self,
        catalog: Option<crate::access::PermissionCatalog>,
    ) -> Self {
        self.catalog = catalog;
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    fn find(&self, method: &Method, path: &str) -> Option<&Command> {
        self.commands.iter().find(|command| command.method == method && command.path == path)
    }
}

/// Commands with `x-approval: "agent"` in the documentation of module `module` (full path
/// `/api/v1/<module>...`), and writes `202` into their documentation.
pub(crate) fn rules(module: &str, openapi: &mut OpenApi) -> Rules {
    let mut commands = Vec::new();
    // Bản JSON của tài liệu: đọc schema thân lệnh (và `$ref` tới `components`) để biết trường nào là bí mật.
    let document = serde_json::to_value(&*openapi).unwrap_or_default();
    for (path, item) in &mut openapi.paths.paths {
        let methods = [
            (Method::POST, item.post.as_mut()),
            (Method::PUT, item.put.as_mut()),
            (Method::PATCH, item.patch.as_mut()),
            (Method::DELETE, item.delete.as_mut()),
        ];
        for (method, operation) in methods {
            let Some(operation) = operation else { continue };
            let marked = operation
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.get("x-approval"))
                .is_some_and(|value| value == "agent");
            if !marked {
                continue;
            }
            let names = |key: &str| {
                operation
                    .extensions
                    .as_ref()
                    .and_then(|extensions| extensions.get(key))
                    .and_then(|value| value.as_array().cloned())
                    .map(|values| {
                        values
                            .into_iter()
                            .filter_map(|value| value.as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    })
            };
            let permissions = names("x-permissions").unwrap_or_default();
            let mut unless = operation
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.get("x-approval-unless"))
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default();
            let at = format!(
                "/paths/{}/{}",
                path.replace('~', "~0").replace('/', "~1"),
                method.as_str().to_ascii_lowercase()
            );
            // Kiểu JSON có tham số (`application/json; charset=utf-8`) hay hậu tố `+json` vẫn là JSON.
            let body = document
                .pointer(&format!("{at}/requestBody/content"))
                .and_then(serde_json::Value::as_object)
                .and_then(|content| {
                    content.iter().find_map(|(media, value)| {
                        let media = media.split(';').next().unwrap_or_default().trim();
                        (media == "application/json" || media.ends_with("+json"))
                            .then(|| value.get("schema"))
                            .flatten()
                    })
                });
            let schema =
                body.map(|schema| details::BodySchema::of(&document, schema)).unwrap_or_default();
            // Trường gõ sai tên: thân có tên sai đó sẽ qua mặt bước duyệt mà lệnh vẫn đọc trường thật. Bỏ hẳn miễn duyệt.
            if let Some(field) = unless
                .keys()
                .find(|field| !body.is_some_and(|body| details::has_field(&document, body, field)))
                .cloned()
            {
                tracing::error!(%path, field, "`approval_unless` names a field the body does not declare; every call waits");
                unless.clear();
            }
            let takes_header = |header: &str| {
                document
                    .pointer(&format!("{at}/parameters"))
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|parameter| {
                        parameter.get("in").is_some_and(|place| place == "header")
                            && parameter
                                .get("name")
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(|name| name.eq_ignore_ascii_case(header))
                    })
            };
            let takes = version::Takes {
                version: takes_header("if-match"),
                absence: takes_header("if-none-match"),
            };
            let spared = if unless.is_empty() {
                String::new()
            } else {
                format!(" A body with {} runs at once, without approval.", unless::listed(&unless))
            };
            let response = utoipa::openapi::ResponseBuilder::new()
                .description(format!(
                    "Called by an AI agent (API key of kind `agent`): nothing was done yet. The \
                     body is the approval request (`data`; `details` shows the person who decides \
                     every field of this command); sending the same command again while \
                     it waits returns this same request. Once a person approves it, send the \
                     same request again, with the same `Idempotency-Key`, and the header \
                     `Autoxide-Approval: <id>`.{spared}",
                ))
                .content(
                    "application/json",
                    utoipa::openapi::ContentBuilder::new()
                        .schema(Some(utoipa::openapi::schema::Object::new()))
                        .build(),
                )
                .build();
            operation.responses.responses.insert("202".to_owned(), response.into());
            let problem = |description: &str| {
                utoipa::openapi::ResponseBuilder::new()
                    .description(description)
                    .content(
                        "application/problem+json",
                        utoipa::openapi::ContentBuilder::new()
                            .schema(Some(utoipa::openapi::Ref::from_schema_name("Problem")))
                            .build(),
                    )
                    .build()
            };
            // Lệnh tự khai 409 của mình thì nối câu này vào mô tả đó, không bỏ qua.
            const REFUSED: &str = "The `Autoxide-Approval` header names no approved request for exactly this \
                command by this credential (`kernel.approval_invalid`): it may be pending, \
                rejected, expired, already used, or for another command. Or the person who \
                approved it can no longer approve it (`kernel.approval_approver_revoked`): ask \
                again without the header.";
            match operation.responses.responses.entry("409".to_owned()) {
                std::collections::btree_map::Entry::Vacant(none) => {
                    none.insert(problem(REFUSED).into());
                }
                std::collections::btree_map::Entry::Occupied(mut own) => {
                    if let utoipa::openapi::RefOr::T(own) = own.get_mut() {
                        own.description = format!("{} {REFUSED}", own.description.trim_end());
                    }
                }
            }
            if takes.version || takes.absence {
                operation.responses.responses.entry("412".to_owned()).or_insert_with(|| {
                    problem("The record changed since you read it (`precondition_failed`).").into()
                });
                operation.responses.responses.entry("428".to_owned()).or_insert_with(|| {
                    problem(
                        if takes.absence {
                            "Called by an AI agent without the version of the record in `If-Match`, or \
                             `If-None-Match: *` when there is no record yet \
                             (`kernel.approval_version_required`): a person approves the command for \
                             what the agent saw. If the record changed, or was created, by the time the \
                             approved command runs, nothing is done: 412 `kernel.approval_outdated`, ask \
                             again."
                        } else {
                            "Called by an AI agent without the version of the record in `If-Match` \
                             (`kernel.approval_version_required`): a person approves the command for \
                             that version. If the record changed by the time the approved command runs, \
                             nothing is done: 412 `kernel.approval_outdated`, ask again."
                        },
                    )
                    .into()
                });
            }
            operation.responses.responses.entry("422".to_owned()).or_insert_with(|| {
                problem(
                    "Invalid values; see `errors`. Called by an AI agent: also when the command is too large \
                     to show in full to the person who approves it (`body`, code `too_large`).",
                )
                .into()
            });
            operation.responses.responses.entry("503".to_owned()).or_insert_with(|| {
                problem(
                    "The approval request of this command is changing (`kernel.approval_busy`): \
                     send the same request again.",
                )
                .into()
            });
            commands.push(Command {
                method,
                path: format!("{}/{module}{path}", crate::http::API_PREFIX),
                permissions,
                takes,
                schema,
                unless,
            });
        }
    }
    Rules { commands, catalog: None }
}

/// Layer in front of commands that need approval (see the top of the file). Not an agent, or a command that is not marked: passes through.
pub(crate) async fn gate(rules: Arc<Rules>, request: Request, next: Next) -> Response {
    let Some(command) = request
        .extensions()
        .get::<MatchedPath>()
        .and_then(|matched| rules.find(request.method(), matched.as_str()))
        .cloned()
    else {
        return next.run(request).await;
    };
    match checked(command, rules.catalog.as_ref(), request, next).await {
        Ok(response) => response,
        Err(error) => {
            let mut response = error.into_response();
            response.extensions_mut().insert(Refused);
            response
        }
    }
}

async fn checked(
    command: Command,
    catalog: Option<&crate::access::PermissionCatalog>,
    request: Request,
    next: Next,
) -> Result<Response, Error> {
    let Command { permissions, schema, takes, unless, .. } = command;
    let (mut parts, body) = request.into_parts();
    // Không xác thực được thì để handler trả 401 như thường.
    let Ok(principal) = Principal::from_request_parts(&mut parts, &()).await else {
        return Ok(next.run(Request::from_parts(parts, body)).await);
    };
    if principal.actor_kind() != ActorKind::Agent {
        return Ok(next.run(Request::from_parts(parts, body)).await);
    }
    let tenant = TenantContext::from_request_parts(&mut parts, &()).await?;
    let bytes = axum::body::to_bytes(body, MAX_BODY).await.map_err(|_| {
        Error::validation(vec![FieldError::new(
            "body",
            "invalid",
            "is too large for a command that needs approval",
        )])
    })?;
    // Khách có thể bị tạm khoá, đặt chỉ đọc hay xoá trong lúc chờ thân: không ghi yêu cầu duyệt cho khách đó.
    Box::pin(crate::tenancy::request::after_body(&parts.method, &parts.extensions)).await?;
    if unless::spared(&unless, &bytes) {
        return Ok(next.run(Request::from_parts(parts, Body::from(bytes))).await);
    }
    // Địa chỉ ĐẦY ĐỦ (`/api/v1/<module>/…`): `parts.uri` đã bị router lồng cắt tiền tố của module, nên hai module có
    // cùng đuôi đường dẫn sẽ chung băm — duyệt lệnh của module này dùng được cho module kia.
    let full = parts.extensions.get::<axum::extract::OriginalUri>().map(|original| &original.0);
    let target = full
        .unwrap_or(&parts.uri)
        .path_and_query()
        .map_or_else(|| parts.uri.path(), |path| path.as_str());
    let version = version::of(&parts.headers, takes)?;
    // Băm byte thô của thân (không qua `from_utf8_lossy`: hai thân khác byte không được ra cùng băm).
    // Dòng phiên bản đứng TRƯỚC method (method không chứa `:`): không trùng được với thân của lệnh khác, và lệnh không gửi
    // hai header này băm như bản trước (yêu cầu đang chờ lúc nâng cấp vẫn dùng được).
    let mut head: String = version.hashed.iter().map(|line| format!("{line}\n")).collect();
    head.push_str(&format!("{}\n{target}\n", parts.method));
    let hash = hashed(&tenant, "autoxide/approvals/command/v1", &head, &bytes).await?;
    // Credential uỷ quyền (API key hay grant OAuth): lệnh đã duyệt chỉ dùng lại được bằng đúng credential đó.
    let api_key = principal.credential_id();
    if parts.headers.contains_key(&APPROVAL_HEADER) {
        let used = match named_in(&parts.headers) {
            Some(id) => {
                let authenticator = parts.extensions.get::<Arc<dyn crate::access::Authenticator>>();
                let authenticator = authenticator.map(Arc::as_ref);
                let user = principal.user_id();
                command::consume(&tenant, id, user, api_key, &hash, authenticator, catalog).await?
            }
            None => None,
        };
        let Some(command::Used { requester, approval, approver }) = used else {
            return Err(Error::conflict(
                "kernel.approval_invalid",
                "The `Autoxide-Approval` header names no approved request for exactly this \
                 command (same method, address, `If-Match`, `If-None-Match` and body) by you: it may be pending, rejected, \
                 expired, already used, or for another command. `GET \
                 /api/v1/kernel/approvals` tells which. If it is used but you never got an answer, check \
                 whether the command took effect; to ask again, send the command without this header.",
            ));
        };
        // Lệnh chạy trong phạm vi agent có LÚC XIN và không quá quyền của người duyệt: chủ key được nới quyền trong lúc chờ
        // duyệt thì lần gửi lại không rộng hơn, và thứ người duyệt không tự làm được thì handler từ chối. Handler đọc
        // `Principal` đã xác thực từ extension của request.
        // Người duyệt đã xác nhận lại lúc duyệt (`decide`): việc đòi xác nhận riêng trong service không chặn key của agent.
        // Vào được cửa quyền của endpoint nhờ một permission thì phần chung cũng phải còn permission mở được nó: handler có thể
        // không tự hỏi lại. (Người dùng cuối vào bằng `end_users` thì không nhờ permission nào.)
        let by_permission = permissions.iter().any(|name| principal.allows(name));
        let bounded =
            within_approved(&tenant, principal, &requester, approver, approval, catalog).await?;
        if by_permission {
            bounded.require_any_named(&permissions)?;
        }
        parts.extensions.insert(crate::tenancy::request::Authenticated(bounded));
        let mut response = next.run(Request::from_parts(parts, Body::from(bytes))).await;
        // Bị từ chối vì quyền (404: có bản ghi, nhưng ngoài tầm của một trong hai người): lượt duyệt đã dùng, và người khác
        // duyệt thì có thể được, nên không giữ câu này theo `Idempotency-Key` — xin lại cùng key thành một yêu cầu mới.
        if matches!(response.status(), StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
            response.extensions_mut().insert(Refused);
            return Ok(response);
        }
        // Bản ghi đổi sau lúc xin: lượt duyệt là cho phiên bản cũ, nói rõ phải xin lại thay vì "gửi ETag mới".
        if version.seen.is_some() && response.status() == StatusCode::PRECONDITION_FAILED {
            let refused = response.extensions().get::<Arc<Error>>().map(Arc::as_ref);
            return Ok(version::outdated(refused).into_response());
        }
        return Ok(response);
    }
    // Cùng credential gửi lại đúng lệnh này khi yêu cầu cũ còn chờ: trả lại chính yêu cầu đó (không tạo thêm).
    let asked = command::Asked {
        what: command::What::Rest { method: &parts.method, target, seen: version.seen.as_ref() },
        schema: &schema,
        body: &bytes,
        permissions: &permissions,
        requester: requester_snapshot(&principal)?,
        hash: &hash,
    };
    let id = command::ask(&tenant, &principal, asked).await?;
    // Vừa ghi: đọc qua kết nối ghi, bản sao đọc có thể chưa có dòng này.
    let view = find_view_latest(&tenant, id).await?;
    let mut response = (StatusCode::ACCEPTED, axum::Json(Data { data: view })).into_response();
    response.extensions_mut().insert(Pending(id));
    Ok(response)
}

/// The hash an approval is bound to: `head` (which command) and `body` (its exact input), keyed for `purpose`.
//
// HMAC với khoá máy chủ (không phải SHA-256 trần): băm giữ trong database, mà thân có thể là mật khẩu
// (`PUT /users/{id}/password`) — ai có bản backup cũng không đoán ngược được khi không có khoá. Mỗi đường (REST, MCP) một
// khoá dẫn xuất: lượt duyệt của đường này không bao giờ khớp lệnh của đường kia.
async fn hashed(
    tenant: &TenantContext,
    purpose: &str,
    head: &str,
    body: &[u8],
) -> Result<String, Error> {
    use hmac::{Hmac, KeyInit, Mac};
    let secret = tenant.secret().ok_or_else(|| {
        Error::internal("a command that needs approval reached a tenant without the server key")
    })?;
    let key = secret.derive(purpose).await?;
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&key)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
    mac.update(head.as_bytes());
    mac.update(body);
    Ok(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        mac.finalize().into_bytes(),
    ))
}

/// `now` (the agent resending an approved command) narrowed to what it could do when it asked (`requester`, see
/// [`requester_snapshot`]; empty for a request recorded before that was kept), then also to what `approver` may do.
async fn within_approved(
    tenant: &TenantContext,
    now: Principal,
    requester: &str,
    approver: Principal,
    approval: crate::access::CommandApproval,
    catalog: Option<&crate::access::PermissionCatalog>,
) -> Result<Principal, Error> {
    // Lệnh sắp chạy trong phần chung này: cây tổ chức đọc bản vừa commit (đơn vị vừa chuyển nhánh).
    let latest = tenant.reading_latest();
    let mut agent = now.clone();
    if !requester.is_empty() {
        let asked: crate::access::PrincipalSnapshot =
            serde_json::from_str(requester).map_err(Error::internal)?;
        agent = common(&latest, agent, &asked.restore(), catalog).await?;
    }
    let both = common(&latest, agent.clone(), &approver, catalog).await?;
    Ok(both.approved_between(approval, now, agent, approver))
}

#[cfg(test)]
mod rules_tests;
