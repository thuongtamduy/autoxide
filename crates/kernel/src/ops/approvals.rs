//! Commands that need approval when an agent calls them.
//!
//! A module marks a risky command with the OpenAPI extension `x-approval: "agent"` on `#[utoipa::path]`. When
//! the caller is an agent (an API key of kind `agent`), the [`gate`] layer does not let the command run: it
//! records an **approval request** (`kernel_approval_requests`, tenant level) and returns `202` with that
//! request. A person holding every one of the command's permissions the agent holds (at least as widely as the agent:
//! the request keeps the agent's reach) approves or rejects it
//! (`POST /api/v1/kernel/approvals/{id}/approve` | `/reject`, event `kernel.approval_decided`). Once
//! request shows the person who decides what the command would do (`details`: every query parameter and body field,
//! secrets masked, never cut; see [`details`]). Once
//! approved, the agent resends **exactly** the same request (same method, path, body, and the same
//! `Idempotency-Key`) with the header `Autoxide-Approval: <id>`; each approval lets the command run once,
//! within the deadline (24 hours by default).
//!
//! The idempotency layer does not keep this `202` response (see [`Pending`]): resending the same key after
//! approval runs the command for real. The corresponding MCP tool declares `Tool::requires_approval_for_agent`:
//! an agent calling that tool is refused and pointed to the REST path to ask for approval (MCP cannot do what
//! REST forbids).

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

mod details;
mod labels;
mod personal;
mod raise;
mod rest;
#[cfg(test)]
mod secret_fields;
mod store;
mod who;
mod work;

use details::ApprovalDetails;
pub(crate) use personal::{CLEAN_APPROVALS, CleanApprovals, WithApprovals, retention_policy};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub use raise::{NewApproval, decider, raise, withdraw};
pub(crate) use rest::{ApprovalsState, routes, tools};
use store::*;
#[allow(unused_imports)]
pub(crate) use store::{ApprovalView, list_for, page_for};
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
);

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
    /// What the request schema says about the body's fields (secrets, declared names), for the details.
    schema: details::BodySchema,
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
            let pointer = format!(
                "/paths/{}/{}/requestBody/content",
                path.replace('~', "~0").replace('/', "~1"),
                method.as_str().to_ascii_lowercase()
            );
            // Kiểu JSON có tham số (`application/json; charset=utf-8`) hay hậu tố `+json` vẫn là JSON.
            let schema = document
                .pointer(&pointer)
                .and_then(serde_json::Value::as_object)
                .and_then(|content| {
                    content.iter().find_map(|(media, value)| {
                        let media = media.split(';').next().unwrap_or_default().trim();
                        (media == "application/json" || media.ends_with("+json"))
                            .then(|| value.get("schema"))
                            .flatten()
                    })
                })
                .map(|schema| details::BodySchema::of(&document, schema))
                .unwrap_or_default();
            let response = utoipa::openapi::ResponseBuilder::new()
                .description(
                    "Called by an AI agent (API key of kind `agent`): nothing was done yet. The \
                     body is the approval request (`data`; `details` shows the person who decides \
                     every field of this command); sending the same command again while \
                     it waits returns this same request. Once a person approves it, send the \
                     same request again, with the same `Idempotency-Key`, and the header \
                     `Autoxide-Approval: <id>`.",
                )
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
            operation.responses.responses.entry("409".to_owned()).or_insert_with(|| {
                problem(
                    "The `Autoxide-Approval` header names no approved request for exactly this \
                     command by this credential (`kernel.approval_invalid`): it may be pending, \
                     rejected, expired, already used, or for another command.",
                )
                .into()
            });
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
                schema,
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
        Err(error) => error.into_response(),
    }
}

async fn checked(
    command: Command,
    catalog: Option<&crate::access::PermissionCatalog>,
    request: Request,
    next: Next,
) -> Result<Response, Error> {
    let Command { permissions, schema, .. } = command;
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
    // Địa chỉ ĐẦY ĐỦ (`/api/v1/<module>/…`): `parts.uri` đã bị router lồng cắt tiền tố của module, nên hai module có
    // cùng đuôi đường dẫn sẽ chung băm — duyệt lệnh của module này dùng được cho module kia.
    let full = parts.extensions.get::<axum::extract::OriginalUri>().map(|original| &original.0);
    let target = full
        .unwrap_or(&parts.uri)
        .path_and_query()
        .map_or_else(|| parts.uri.path(), |path| path.as_str());
    // Băm byte thô của thân (không qua `from_utf8_lossy`: hai thân khác byte không được ra cùng băm).
    // HMAC với khoá máy chủ (không phải SHA-256 trần): băm giữ trong database, mà thân có thể là mật khẩu
    // (`PUT /users/{id}/password`) — ai có bản backup cũng không đoán ngược được khi không có khoá.
    let hash = {
        use hmac::{Hmac, KeyInit, Mac};
        let secret = tenant.secret().ok_or_else(|| {
            Error::internal("a command that needs approval reached a tenant without the server key")
        })?;
        let key = secret.derive("autoxide/approvals/command/v1").await?;
        let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&key)
            .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
        mac.update(format!("{}\n{target}\n", parts.method).as_bytes());
        mac.update(&bytes);
        base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            mac.finalize().into_bytes(),
        )
    };
    // Credential uỷ quyền (API key hay grant OAuth): lệnh đã duyệt chỉ dùng lại được bằng đúng credential đó.
    let api_key = principal.credential_id();
    if parts.headers.contains_key(&APPROVAL_HEADER) {
        let used = match named_in(&parts.headers) {
            Some(id) => consume(&tenant, id, principal.user_id(), api_key, &hash).await?,
            None => None,
        };
        let Some(requester) = used else {
            return Err(Error::conflict(
                "kernel.approval_invalid",
                "The `Autoxide-Approval` header names no approved request for exactly this \
                 command (same method, address and body) by you: it may be pending, rejected, \
                 expired, already used, or for another command.",
            ));
        };
        // Lệnh chạy trong phạm vi agent có LÚC XIN (người duyệt đã xét đúng phạm vi đó): chủ key được nới quyền trong
        // lúc chờ duyệt thì lần gửi lại không rộng hơn. Handler đọc `Principal` đã xác thực từ extension của request.
        let bounded =
            within_requested(&tenant, principal, &requester, &permissions, catalog).await?;
        parts.extensions.insert(crate::tenancy::request::Authenticated(bounded));
        return Ok(next.run(Request::from_parts(parts, Body::from(bytes))).await);
    }
    // Cùng credential gửi lại đúng lệnh này khi yêu cầu cũ còn chờ: trả lại chính yêu cầu đó (không tạo thêm).
    expire_stale(&tenant, principal.user_id(), api_key, &hash).await?;
    let id = match pending_of(&tenant, principal.user_id(), api_key, &hash).await? {
        Some(id) => id,
        None => {
            let id = Uuid::now_v7();
            let now = now();
            let (path, query) =
                target.split_once('?').map_or((target, None), |(path, query)| (path, Some(query)));
            // Cột `summary` dài 600 ký tự: đường dẫn dài hơn bị cắt (theo ký tự, không cắt giữa ký tự nhiều byte), đánh
            // dấu `…`; đường dẫn đầy đủ nằm trong `details` (`@path`).
            let line = format!("{} {}", parts.method, path);
            let cut = line.chars().count() > 600;
            let summary: String =
                if cut { line.chars().take(599).chain(['…']).collect() } else { line };
            // Dựng từ CHÍNH byte vừa băm: lệnh chỉ chạy lại được với đúng các byte này, nên người duyệt thấy đúng lệnh sẽ chạy.
            let details = details::build(&schema, cut.then_some(path), query, &bytes)?;
            let details = serde_json::to_string(&details).map_err(Error::internal)?;
            let insert = SqlQuery::insert()
                .into_table(Alias::new(TABLE))
                .columns([
                    "id",
                    "tenant_id",
                    "requested_by",
                    "api_key_id",
                    "summary",
                    "details",
                    "body_hash",
                    "permissions",
                    "requester",
                    "status",
                    "expires_at",
                    "created_at",
                ])
                .values_panic([
                    id.into(),
                    tenant.id().as_uuid().into(),
                    principal.user_id().into(),
                    api_key.into(),
                    summary.into(),
                    details.into(),
                    hash.clone().into(),
                    serde_json::to_string(&permissions).map_err(Error::internal)?.into(),
                    requester_snapshot(&principal, &permissions)?.into(),
                    "pending".into(),
                    (now + SignedDuration::from_hours(LIFETIME_HOURS)).into(),
                    now.into(),
                ])
                .to_owned();
            let id = match tenant.database().write().execute(&insert).await {
                Ok(_) => {
                    tracing::info!(approval_id = %id, "command of an agent waits for approval");
                    id
                }
                // Hai request song song cùng lệnh: chỉ mục duy nhất (một dòng `pending` cho mỗi lệnh và credential,
                // kể cả khi không có credential: chỉ mục riêng cho nhánh NULL, xem migration m0003)
                // để một bên thắng; bên thua nhận lại yêu cầu của bên thắng. Bên thắng quá hạn đúng giữa chừng
                // (không đọc lại được): đánh `expired` rồi thử thêm một lần.
                Err(error)
                    if matches!(
                        error.sql_err(),
                        Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
                    ) =>
                {
                    match pending_of(&tenant, principal.user_id(), api_key, &hash).await? {
                        Some(found) => found,
                        None => {
                            expire_stale(&tenant, principal.user_id(), api_key, &hash).await?;
                            match tenant.database().write().execute(&insert).await {
                                Ok(_) => id,
                                Err(_) => pending_of(&tenant, principal.user_id(), api_key, &hash)
                                    .await?
                                    .ok_or_else(|| {
                                        Error::unavailable(
                                            "kernel.approval_busy",
                                            "The approval request for this command is changing; send it again.",
                                        )
                                    })?,
                            }
                        }
                    }
                }
                Err(error) => return Err(error.into()),
            };
            // Hạn lưu của `details`: job dọn của khách (một job chờ mỗi khách).
            personal::queue_cleanup(&tenant).await?;
            id
        }
    };
    // Vừa ghi: đọc qua kết nối ghi, bản sao đọc có thể chưa có dòng này.
    let view = find_view_latest(&tenant, id).await?;
    let mut response = (StatusCode::ACCEPTED, axum::Json(Data { data: view })).into_response();
    response.extensions_mut().insert(Pending(id));
    Ok(response)
}

/// The command's own rows (not a module's request) of this credential, in the shape the lookups below share.
fn same_command(
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
) -> sea_orm::sea_query::Condition {
    let same_credential = match credential {
        Some(id) => Expr::col(Alias::new("api_key_id")).eq(id),
        None => Expr::col(Alias::new("api_key_id")).is_null(),
    };
    sea_orm::sea_query::Condition::all()
        .add(Expr::col(Alias::new("requested_by")).eq(user_id))
        .add(same_credential)
        .add(Expr::col(Alias::new("body_hash")).eq(hash))
        .add(Expr::col(Alias::new("kind")).is_null())
}

/// Marks as `expired` the old waiting request for this command that ran out of time, so that a new one may be
/// recorded (the unique index covers `pending` rows only).
async fn expire_stale(
    tenant: &TenantContext,
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
) -> Result<(), Error> {
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "expired")
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .cond_where(same_command(user_id, credential, hash))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).lte(now()))
        .to_owned();
    tenant.database().write().execute(&update).await?;
    Ok(())
}

/// The request of this command that still waits for a person, if any (read through the write connection: it may
/// have been recorded a moment ago).
async fn pending_of(
    tenant: &TenantContext,
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
) -> Result<Option<Uuid>, Error> {
    let select = SqlQuery::select()
        .column(Alias::new("id"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .cond_where(same_command(user_id, credential, hash))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(now()))
        .to_owned();
    let row = tenant.database().write().query_one(&select).await?;
    Ok(match row {
        Some(row) => Some(row.try_get("", "id")?),
        None => None,
    })
}

/// `principal` (the agent resending an approved command) narrowed, for the command's `permissions`, to the reach it
/// had when it asked (`requester`, see [`requester_snapshot`]); its other permissions stay as they are. A request
/// recorded before the reach was kept (`requester` empty): unchanged.
async fn within_requested(
    tenant: &TenantContext,
    principal: Principal,
    requester: &str,
    permissions: &[String],
    catalog: Option<&crate::access::PermissionCatalog>,
) -> Result<Principal, Error> {
    if requester.is_empty() || permissions.is_empty() {
        return Ok(principal);
    }
    let snapshot: crate::access::PrincipalSnapshot =
        serde_json::from_str(requester).map_err(Error::internal)?;
    let asked = snapshot.restore();
    let Some(asked) = asked.grant_map() else { return Ok(principal) };
    // Chưa đặt catalog: catalog rỗng — `bounded_by` coi tên lạ là theo phạm vi, tức mọi permission đều bị cắt theo bản
    // chụp (đúng doc `Extras::permissions`). Người có mọi quyền không liệt kê hết được tên nên chỉ còn các permission
    // của lệnh (cắt theo bản chụp): thà hẹp còn hơn rộng.
    let empty;
    let catalog = match catalog {
        Some(catalog) => catalog,
        None => {
            empty = crate::access::PermissionCatalog::new(Vec::new()).map_err(|problems| {
                Error::internal(format!("empty permission catalog: {problems:?}"))
            })?;
            &empty
        }
    };
    let command = |name: &str| permissions.iter().any(|permission| permission == name);
    // Giới hạn: permission của lệnh theo bản chụp lúc xin (thiếu trong bản chụp = lúc xin không có = bỏ); mọi permission
    // khác theo hiện tại (giữ nguyên).
    let mut limit: Vec<(String, crate::access::Grant)> = asked
        .iter()
        .filter(|(name, _)| command(name))
        .flat_map(|(name, grants)| grants.iter().map(move |grant| (name.clone(), *grant)))
        .collect();
    match principal.grant_map() {
        Some(now) => limit.extend(
            now.iter()
                .filter(|(name, _)| !command(name))
                .flat_map(|(name, grants)| grants.iter().map(move |grant| (name.clone(), *grant))),
        ),
        None => {
            let everywhere = crate::access::Grant::new(
                crate::tenancy::root_of(principal.tenant_id()),
                crate::access::Scope::Tenant,
            );
            limit.extend(
                catalog
                    .iter()
                    .filter(|permission| !command(permission.name()))
                    .map(|permission| (permission.name().to_owned(), everywhere)),
            );
        }
    }
    let limit = Principal::with_grants(principal.user_id(), limit).in_tenant(principal.tenant_id());
    principal.bounded_by(tenant, &limit, catalog).await
}

/// Uses approval `id` for the command with hash `hash` of `user_id` through `credential`: once, within the
/// deadline. The agent's reach kept when it asked (`requester`, empty for an older request) when it could be used
/// (a conditional update: of two simultaneous sends only one gets through).
async fn consume(
    tenant: &TenantContext,
    id: Uuid,
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
) -> Result<Option<String>, Error> {
    // Chỉ đúng credential đã xin (API key / grant OAuth): key agent khác của cùng người không dùng được bản đã duyệt.
    let same_credential = match credential {
        Some(id) => Expr::col(Alias::new("api_key_id")).eq(id),
        None => Expr::col(Alias::new("api_key_id")).is_null(),
    };
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "used")
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("requested_by")).eq(user_id))
        .and_where(same_credential)
        .and_where(Expr::col(Alias::new("body_hash")).eq(hash))
        .and_where(Expr::col(Alias::new("status")).eq("approved"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(now()))
        .to_owned();
    if tenant.database().write().execute(&update).await?.rows_affected() != 1 {
        return Ok(None);
    }
    let select = SqlQuery::select()
        .column(Alias::new("requester"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = tenant.database().write().query_one(&select).await?;
    let requester = match row {
        Some(row) => row.try_get::<Option<String>>("", "requester")?,
        None => None,
    };
    Ok(Some(requester.unwrap_or_default()))
}

fn now() -> Timestamp {
    Timestamp::now()
}
