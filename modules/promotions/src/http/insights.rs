//! Chạy thử, xung đột, lịch, số liệu. Chỉ đọc.

use autoxide_kernel::time::Date;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::Cart;
use crate::http::dto::PromotionListItem;
use crate::insights::{Conflict, DailyStats, Simulation, range_and_page};
use crate::model::{Kind, Status};
use crate::permissions::READ;
use crate::programs::PromotionFilter;
use crate::service::PromotionsService;

pub(crate) fn routes(service: Arc<PromotionsService>) -> Routes {
    routes![simulate, conflicts, calendar, stats,].with_state(service)
}

/// Carts to compute with and without the promotion.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = PromotionsSimulateRequest)]
pub(crate) struct SimulateRequest {
    /// 1 to 20 carts, each as the body of `POST /api/v1/promotions/evaluate`.
    pub carts: Vec<Cart>,
}

// Service kiểm giỏ và số giỏ (gom lỗi một lần).
impl Validate for SimulateRequest {
    fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

/// Try a promotion on sample carts.
///
/// Requires `promotions.read` at the promotion's unit and at the selling unit of every cart. Each
/// cart is computed with the promotion (even while it is a draft or paused) and without it.
/// Nothing is written or held.
#[endpoint(
    post,
    path = "/promotions/{id}/simulate",
    permission = "promotions.read",
    operation_id = "simulate_promotion",
    params(("id" = Uuid, Path, description = "Id of the promotion.")),
    request_body = SimulateRequest,
    responses(
        (status = 200, description = "One result per cart, in the order sent.", body = Data<Vec<Simulation>>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.read` (code `permission_denied`), or a cart sells at a unit outside your scope (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No such promotion in your scope; code `promotions.not_found`.", body = Problem),
        (status = 422, description = "No cart or more than 20, or a cart is invalid; see `errors`.", body = Problem),
    )
)]
async fn simulate(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(body): ValidJson<SimulateRequest>,
) -> Result<Data<Vec<Simulation>>, Error> {
    principal.may_attempt(&READ)?;
    Ok(Data { data: service.simulate(&tenant, &principal, id, &body.carts).await? })
}

/// List the promotions that may clash with this one.
///
/// Requires `promotions.read`. Other promotions of the same unit, at the same time, on shared
/// targets and in the same class, where one side is exclusive: only one of them applies to a
/// line. A warning, never a block (`activate` returns it in `warnings`). Newest first unless
/// `order=asc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/promotions/{id}/conflicts",
    permission = "promotions.read",
    operation_id = "list_promotion_conflicts",
    params(("id" = Uuid, Path, description = "Id of the promotion."), PageQuery),
    responses(
        (status = 200, description = "One page of the clashing promotions (empty when none).", body = Page<Conflict>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such promotion in your scope; code `promotions.not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn conflicts(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<Conflict>, Error> {
    principal.may_attempt(&READ)?;
    let page = PageRequest::try_from(page)?;
    service.conflicts(&tenant, &principal, id, &page).await
}

/// A range of days (Vietnam dates, both included).
#[derive(Debug, Deserialize, Params)]
pub(crate) struct RangeQuery {
    /// First day, `YYYY-MM-DD`.
    pub from: Date,
    /// Last day, `YYYY-MM-DD`; at most 366 days after `from`.
    pub to: Date,
}

/// Days and unit of the calendar.
#[derive(Debug, Deserialize, Params)]
pub(crate) struct CalendarQuery {
    /// First day, `YYYY-MM-DD` (Vietnam date).
    pub from: Date,
    /// Last day, `YYYY-MM-DD`; at most 366 days after `from`.
    pub to: Date,
    /// Only promotions of this unit.
    pub org_id: Option<Uuid>,
}

/// List the promotions running on some days (calendar).
///
/// Requires `promotions.read`. Promotions in your scope whose time overlaps the days, scheduled,
/// running, paused or ended (not drafts or cancelled ones). Oldest first; follow
/// `pagination.next_cursor` for more.
#[endpoint(
    get,
    path = "/promotions/calendar",
    permission = "promotions.read",
    operation_id = "promotion_calendar",
    params(CalendarQuery, PageQuery),
    responses(
        (status = 200, description = "One page of promotions.", body = Page<PromotionListItem>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "`from` is after `to`, the range is longer than 366 days or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn calendar(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CalendarQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<PromotionListItem>, Error> {
    principal.may_attempt(&READ)?;
    let page = range_and_page(query.from, query.to, page)?;
    let filter = PromotionFilter {
        org_id: query.org_id,
        window: Some((
            crate::compliance::day_start(query.from),
            crate::compliance::day_start(query.to.succ().unwrap_or(query.to)),
        )),
        ..PromotionFilter::default()
    };
    let found = service.list_promotions(&tenant, &principal, &filter, &page).await?;
    Ok(found.map(|(row, title)| PromotionListItem {
        id: row.id,
        org_id: row.org_id,
        title,
        kind: Kind::parse(&row.kind).unwrap_or(Kind::PercentOff),
        status: Status::parse(&row.status).unwrap_or(Status::Draft),
        starts_at: row.starts_at,
        ends_at: row.ends_at,
        usage_count: row.usage_count,
    }))
}

/// Get the daily counts of a promotion.
///
/// Requires `promotions.read`. Confirmed uses, discount given, order value and who paid, per
/// Vietnam date; days without use are left out. Counts only, no buyer data. Oldest day first
/// unless `order=desc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/promotions/{id}/stats",
    permission = "promotions.read",
    operation_id = "get_promotion_stats",
    params(("id" = Uuid, Path, description = "Id of the promotion."), RangeQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the counts, by day.", body = Page<DailyStats>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such promotion in your scope; code `promotions.not_found`.", body = Problem),
        (status = 422, description = "`from` is after `to`, the range is longer than 366 days or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn stats(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(range): Query<RangeQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<DailyStats>, Error> {
    principal.may_attempt(&READ)?;
    let page = range_and_page(range.from, range.to, page)?;
    service.stats(&tenant, &principal, id, range.from, range.to, &page).await
}
