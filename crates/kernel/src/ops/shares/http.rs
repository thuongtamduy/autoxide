//! REST (`/api/v1/kernel/shares…`) and MCP tools of record shares: both call the same [`Shares`] service.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{NewShare, Share, Shares};
use crate::access::Principal;
use crate::error::Error;
use crate::http::{ValidJson, Validate};
use crate::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use crate::response::{Created, Data, Problem};
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// A relation a share of this kind can carry.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct RelationInfo {
    /// The relation's name.
    #[schema(example = "viewer")]
    pub name: String,
    /// The permissions it gives on the shared record. The person receiving the share must still hold each
    /// permission somewhere (a share widens which records a permission reaches, it never adds a permission).
    pub permissions: Vec<String>,
}

/// A kind of record that can be shared.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct ShareKindInfo {
    /// `<module>.<kind>`, e.g. `notes.note`.
    #[schema(example = "notes.note")]
    pub kind: String,
    /// The permission needed on a record to list, grant and revoke its shares.
    #[schema(example = "notes.write")]
    pub manage: String,
    pub relations: Vec<RelationInfo>,
}

/// What to share.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShareInput {
    /// Kind of the record, from `GET /api/v1/kernel/shares/kinds`.
    #[schema(example = "notes.note")]
    object_kind: String,
    /// Id of the record.
    object_id: Uuid,
    /// `user`, `role` or `org` (everyone whose membership is at that unit, not the units below it).
    #[schema(example = "user")]
    subject_kind: String,
    /// Id of the user, role or organization unit.
    subject_id: Uuid,
    /// One of the kind's relations, e.g. `viewer`. It may give only permissions you hold on the record.
    #[schema(example = "viewer")]
    relation: String,
    /// When the share ends (in the future); omit to keep it until revoked. Sharing again with the same subject
    /// and relation sets the new expiry.
    expires_at: Option<Timestamp>,
}

impl From<ShareInput> for NewShare {
    fn from(input: ShareInput) -> Self {
        NewShare {
            object_kind: input.object_kind,
            object_id: input.object_id,
            subject_kind: input.subject_kind,
            subject_id: input.subject_id,
            relation: input.relation,
            expires_at: input.expires_at,
        }
    }
}

/// Which record's shares to list.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SharesQuery {
    /// Kind of the record, e.g. `notes.note`.
    object_kind: String,
    /// Id of the record.
    object_id: Uuid,
}

fn kinds_of(shares: &Shares) -> Vec<ShareKindInfo> {
    shares
        .kinds()
        .all()
        .into_iter()
        .map(|kind| ShareKindInfo {
            kind: kind.name().to_owned(),
            manage: kind.manage().name().to_owned(),
            relations: kind
                .relations()
                .iter()
                .map(|relation| RelationInfo {
                    name: relation.name().to_owned(),
                    permissions: relation
                        .permissions()
                        .iter()
                        .map(|p| p.name().to_owned())
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

/// List the kinds of records that can be shared.
///
/// Requires signing in, no permission: every shareable kind with its relations and the permissions each
/// relation gives. By kind name; paged with `limit` / `cursor`.
#[utoipa::path(
    get,
    path = "/shares/kinds",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_share_kinds",
    security(("bearer" = [])),
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of shareable kinds, by name.", body = Page<ShareKindInfo>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_share_kinds(
    State(shares): State<Arc<Shares>>,
    _principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<ShareKindInfo>, Error> {
    let page = PageRequest::try_from(page)?;
    page_of(kinds_of(&shares), |kind| kind.kind.clone(), &page)
}

/// List the shares of a record.
///
/// Requires the record kind's manage permission (see `GET /api/v1/kernel/shares/kinds`) on that record. Newest
/// first unless `order=asc`; paged with `limit` / `cursor`. Expired shares stay listed until revoked.
#[utoipa::path(
    get,
    path = "/shares",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_shares",
    security(("bearer" = [])),
    params(SharesQuery, PageQuery),
    responses(
        (status = 200, description = "One page of the record's shares.", body = Page<Share>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "You lack the kind's manage permission. Code `permission_denied`.", body = Problem),
        (status = 404, description = "The kind cannot be shared, or there is no such record for you. Codes `kernel.share_kind_unknown`, `kernel.share_object_not_found`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_shares(
    State(shares): State<Arc<Shares>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<SharesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<Share>, Error> {
    let page = PageRequest::try_from(page)?;
    shares.page(&tenant, &principal, &query.object_kind, query.object_id, &page).await
}

/// Share a record.
///
/// Gives a person, everyone holding a role, or everyone whose membership is at an organization unit a relation
/// (e.g. `viewer`) on one record, until `expires_at` or until revoked. Requires the kind's manage permission on
/// the record and every permission the relation gives (you cannot share access you lack). The receivers must
/// still hold those permissions somewhere: a share widens which records a permission reaches, it never adds a
/// permission. Sharing again with the same subject and relation returns the share with `200` and its new expiry.
/// Only someone who reaches the record through their own scope can share it: a person who reaches it through a share
/// cannot share it on, renew their own share, or revoke others'.
///
/// While you hold temporary access (an activated role), the share ends with it at the latest (`expires_at` is cut to
/// its end) and is withdrawn if it ends early; sharing again then leaves a lasting share someone made as it is
/// (`200`, unchanged). Sharing a relation that gives a sensitive permission needs a recent sign-in.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    post,
    path = "/shares",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!([]))),
    operation_id = "create_share",
    security(("bearer" = [])),
    request_body = ShareInput,
    responses(
        (status = 201, description = "Shared.", body = Data<Share>, headers(("Location" = String, description = "Path of the record's shares."))),
        (status = 200, description = "Already shared with this subject and relation; the expiry is updated (with temporary access, a lasting share is returned unchanged).", body = Data<Share>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes. The relation gives a sensitive permission and the sign-in is not recent: `step_up_required`.", body = Problem),
        (status = 403, description = "You lack the kind's manage permission (`permission_denied`) a permission of the relation on this record (`kernel.share_escalation`), or, for a kind with a guard and a record that is not yours, the guard permission (`kernel.share_guard_missing`). Part of your permissions holds only from some addresses or at some hours and the subject is you, a role you hold or your unit (`kernel.share_self_temporary`). A relation that gives a sensitive permission cannot be shared with an API key or OAuth client (`step_up_not_delegable`).", body = Problem),
        (status = 404, description = "There is no such record for you. Code `kernel.share_object_not_found`.", body = Problem),
        (status = 409, description = "Another request is sharing the same record with the same subject and relation right now; code `kernel.share_busy`. Your temporary access changed or ended while the record was being shared; code `kernel.share_access_ended`. Send it again.", body = Problem),
        (status = 422, description = "`object_kind` (code `kind_unknown`: the kind cannot be shared), `subject_kind`, `subject_id`, `relation` or `expires_at` is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_share(
    State(shares): State<Arc<Shares>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ShareInput>,
) -> Result<Response, Error> {
    let (share, created) = shares.grant(&tenant, &principal, input.into()).await?;
    if created {
        let location = format!(
            "/api/v1/kernel/shares?object_kind={}&object_id={}",
            share.object_kind, share.object_id
        );
        Ok(Created::new(location, share).into_response())
    } else {
        Ok(Data { data: share }.into_response())
    }
}

/// Revoke a share.
///
/// Requires the kind's manage permission on the shared record. Takes effect on the next request.
#[utoipa::path(
    delete,
    path = "/shares/{id}",
    extensions(("x-permissions" = json!([]))),
    operation_id = "delete_share",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the share.")),
    responses(
        (status = 204, description = "Revoked."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "You lack the kind's manage permission. Code `permission_denied`.", body = Problem),
        (status = 404, description = "No share with this id that you can manage. Code `kernel.share_not_found`.", body = Problem),
    )
)]
async fn delete_share(
    State(shares): State<Arc<Shares>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, Error> {
    shares.revoke(&tenant, &principal, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Routes under `/api/v1/kernel`.
pub(crate) fn routes(shares: Shares) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_share_kinds))
        .routes(routes!(list_shares, create_share))
        .routes(routes!(delete_share))
        .with_state(Arc::new(shares))
}

/// Which record's shares to list (MCP).
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSharesInput {
    /// Kind of the record, e.g. `notes.note`.
    object_kind: String,
    /// Id of the record.
    object_id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// Which share to revoke (MCP).
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevokeShareInput {
    /// Id of the share.
    id: Uuid,
}

/// Nothing to send (MCP).
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListShareKindsInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// The answer of `revoke_share`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Revoked {
    /// Always `true`.
    revoked: bool,
}

/// MCP tools: the same service as REST.
pub(crate) fn tools(shares: Shares) -> Vec<crate::mcp::Tool> {
    use crate::mcp::{PageInput, Tool};
    let shares = Arc::new(shares);
    let (kinds, list, grant, revoke) = (shares.clone(), shares.clone(), shares.clone(), shares);
    vec![
        Tool::new(
            "list_share_kinds",
            "List the kinds of records that can be shared, with their relations (e.g. `viewer`) and \
             the permissions each relation gives.",
            move |_tenant: TenantContext, _principal: Principal, input: ListShareKindsInput| {
                let shares = kinds.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None)
                        .with_count(input.count.unwrap_or(false))
                        .natural_page()?;
                    page_of(kinds_of(&shares), |kind| kind.kind.clone(), &page)
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "list_shares",
            "List the shares of one record (needs the kind's manage permission on it).",
            move |tenant: TenantContext, principal: Principal, input: ListSharesInput| {
                let shares = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    shares.page(&tenant, &principal, &input.object_kind, input.object_id, &page).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "share_record",
            "Share one record with a person (`user`), everyone holding a role (`role`) or everyone \
             whose membership is at an organization unit (`org`), with a relation such as `viewer`, \
             optionally until `expires_at`. You can only share access you hold on the record; for a kind with a guard permission, a record \
             that is not yours also needs it.",
            move |tenant: TenantContext, principal: Principal, input: ShareInput| {
                let shares = grant.clone();
                async move { Ok(shares.grant(&tenant, &principal, input.into()).await?.0) }
            },
        )
        .for_any_signed_in()
        .requires_approval_for_agent()
        .idempotent(),
        Tool::new(
            "revoke_share",
            "Revoke a share of a record (needs the kind's manage permission on it).",
            move |tenant: TenantContext, principal: Principal, input: RevokeShareInput| {
                let shares = revoke.clone();
                async move {
                    shares.revoke(&tenant, &principal, input.id).await?;
                    Ok(Revoked { revoked: true })
                }
            },
        )
        .for_any_signed_in()
        // Không chờ người duyệt khi agent gọi, như REST: thu hồi chỉ thu hẹp quyền, và chậm lại mới là rủi ro.
        .destructive(),
    ]
}
