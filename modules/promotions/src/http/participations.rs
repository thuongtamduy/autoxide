//! Người bán tham gia chương trình của sàn.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem, Saved};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::reference::Submitted;
use uuid::Uuid;

use crate::participations::{ParticipationRequest, ParticipationView};
use crate::permissions::{PARTICIPATE, PUBLISH, READ};
use crate::service::PromotionsService;

pub(crate) fn routes(service: Arc<PromotionsService>) -> Routes {
    routes![list_participations, participate, approve_participation, reject_participation,]
        .with_state(service)
}

// Service kiểm mọi trường và gom lỗi một lần.
impl Validate for ParticipationRequest {
    fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

/// Apply to join a platform flash sale with your products.
///
/// Requires `promotions.participate` on your unit (`org_id`), which must be below the unit that
/// runs the promotion. Each product with a sale price or a discount and the units offered. The
/// platform reviews it; once approved, the products join the flash sale and you pay their
/// discount. Applying again before the review replaces the products (200). Only flash sales that
/// have not started take applications.
#[endpoint(
    post,
    path = "/promotions/{id}/participations",
    permission = "promotions.participate",
    operation_id = "apply_to_promotion",
    params(("id" = Uuid, Path, description = "Id of the platform promotion.")),
    request_body = ParticipationRequest,
    responses(
        (status = 201, description = "Applied; waiting for review.", body = Data<ParticipationView>, headers(("Location" = String, description = "Path of the applications of the promotion."))),
        (status = 200, description = "Your waiting application was replaced.", body = Data<ParticipationView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.participate` on your unit; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such promotion above your unit; code `promotions.not_found`.", body = Problem),
        (status = 409, description = "Not a flash sale taking applications (`promotions.participation_closed`) or already approved (`promotions.participation_already_reviewed`).", body = Problem),
        (status = 422, description = "A product is invalid, not yours or already in the promotion; see `errors`.", body = Problem),
    )
)]
async fn participate(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(body): ValidJson<ParticipationRequest>,
) -> Result<Saved<ParticipationView>, Error> {
    principal.may_attempt(&PARTICIPATE)?;
    let location = format!("/api/v1/promotions/promotions/{id}/participations");
    Ok(match service.participate(&tenant, &principal, id, &body).await? {
        Submitted::Created(view) => Saved::Created(Created::new(location, view)),
        Submitted::Replayed(view) => Saved::Existing(view),
    })
}

/// List the applications to a platform promotion.
///
/// Requires `promotions.read` on the promotion's unit (every application) or
/// `promotions.participate` (the applications of your units). Newest first unless `order=asc`;
/// paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/promotions/{id}/participations",
    permission = ["promotions.read", "promotions.participate"],
    operation_id = "list_promotion_participations",
    params(("id" = Uuid, Path, description = "Id of the platform promotion."), PageQuery),
    responses(
        (status = 200, description = "One page of the applications.", body = Page<ParticipationView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing both `promotions.read` and `promotions.participate`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such promotion; code `promotions.not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_participations(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ParticipationView>, Error> {
    if principal.may_attempt(&READ).is_err() {
        principal.may_attempt(&PARTICIPATE)?;
    }
    let page = PageRequest::try_from(page)?;
    service.participations(&tenant, &principal, id, &page).await
}

/// Approve a seller's application.
///
/// Requires `promotions.publish` on the promotion's unit. The products join the flash sale at
/// the prices offered; their discount is paid by the seller. Only before the sale starts.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/promotions/{id}/participations/{participation_id}/approve",
    approval = "agent",
    permission = "promotions.publish",
    operation_id = "approve_promotion_participation",
    params(("id" = Uuid, Path, description = "Id of the platform promotion."), ("participation_id" = Uuid, Path, description = "Id of the application.")),
    responses(
        (status = 200, description = "Approved.", body = Data<ParticipationView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.publish`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such promotion or application; code `promotions.not_found`.", body = Problem),
        (status = 409, description = "Already approved (`promotions.participation_already_reviewed`) or the sale started (`promotions.participation_closed`).", body = Problem),
    )
)]
async fn approve_participation(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, participation_id)): Path<(Uuid, Uuid)>,
) -> Result<Data<ParticipationView>, Error> {
    principal.may_attempt(&PUBLISH)?;
    let view =
        service.review_participation(&tenant, &principal, id, participation_id, true).await?;
    Ok(Data { data: view })
}

/// Reject a seller's application.
///
/// Requires `promotions.publish` on the promotion's unit. The seller can apply again with other
/// products or prices.
#[endpoint(
    post,
    path = "/promotions/{id}/participations/{participation_id}/reject",
    permission = "promotions.publish",
    operation_id = "reject_promotion_participation",
    params(("id" = Uuid, Path, description = "Id of the platform promotion."), ("participation_id" = Uuid, Path, description = "Id of the application.")),
    responses(
        (status = 200, description = "Rejected.", body = Data<ParticipationView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.publish`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such promotion or application; code `promotions.not_found`.", body = Problem),
        (status = 409, description = "Already approved (`promotions.participation_already_reviewed`) or the sale started (`promotions.participation_closed`).", body = Problem),
    )
)]
async fn reject_participation(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, participation_id)): Path<(Uuid, Uuid)>,
) -> Result<Data<ParticipationView>, Error> {
    principal.may_attempt(&PUBLISH)?;
    let view =
        service.review_participation(&tenant, &principal, id, participation_id, false).await?;
    Ok(Data { data: view })
}
