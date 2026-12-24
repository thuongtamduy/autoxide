//! Overview figures: a module contributes a [`FigureSource`] for each of its few key numbers ("requests waiting", "due
//! this month"); `GET /api/v1/kernel/figures` lists the ones the caller may see, each read for their units.
//!
//! One number each, read when asked: no chart, no time series, no cache. Work that someone must pick up one by one
//! belongs to the work inbox (`GET /api/v1/kernel/work`) instead.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{Permission, Principal};
use crate::currency::Currency;
use crate::entitlement::EntitlementsHandle;
use crate::error::Error;
use crate::i18n::{Language, Translations};
use crate::ops::sources::{Entry, Gate, Sources, TenantWide, ask, units};
use crate::pagination::{NaturalOrderPageQuery, Page, PageRequest, page_of};
use crate::response::Problem;
use crate::tenancy::{CallerScope, TenantContext, UnitScope, root_of};

/// What a figure measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FigureKind {
    /// A number of things, in `count`.
    Count,
    /// Money, in `amounts`.
    Money,
}

/// The declaration of a figure: a stable id, a label, the permission it needs, what it measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Figure {
    id: &'static str,
    label: &'static str,
    permission: Permission,
    kind: FigureKind,
    screen: Option<&'static str>,
}

impl Figure {
    /// A number of things. `id` is `<module>.<name>` and never changes; `label` is a short English name, translated by
    /// the key `text:<label>` of the module's translations.
    ///
    /// With a `ScopedPermission` (`X.permission()`) the figure covers the units the caller may see. With any other
    /// permission it is a total of the whole tenant: only callers who hold the permission at the root unit get it.
    pub const fn count(id: &'static str, label: &'static str, permission: Permission) -> Self {
        Figure { id, label, permission, kind: FigureKind::Count, screen: None }
    }

    /// An amount of money, one total per currency; otherwise like [`count`](Self::count).
    pub const fn money(id: &'static str, label: &'static str, permission: Permission) -> Self {
        Figure { id, label, permission, kind: FigureKind::Money, screen: None }
    }

    /// The screen that shows what the figure counts, as the interface names it (the id of a navigation item).
    #[must_use]
    pub const fn screen(self, screen: &'static str) -> Self {
        Figure { screen: Some(screen), ..self }
    }
}

/// The value of a figure, of the kind its [`Figure`] declares.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FigureValue {
    Count(i64),
    /// Totals in the currency's minor unit (`BIGINT` columns `<name>_minor`), each currency once; empty when there is
    /// nothing to add up. Never add amounts of different currencies.
    Money(Vec<(Currency, i64)>),
}

impl FigureValue {
    fn kind(&self) -> FigureKind {
        match self {
            FigureValue::Count(_) => FigureKind::Count,
            FigureValue::Money(_) => FigureKind::Money,
        }
    }
}

/// One overview figure. Contribute it in `start`: `context.contribute::<dyn FigureSource>(Arc::new(…))?`.
///
/// The kernel asks it only when the tenant has the module and the caller holds the figure's permission. All figures of a
/// request share one time limit (`AUTOXIDE_SOURCE_TIMEOUT_MS`): read with one query on an index. A slow or failing figure
/// is listed as not available, without its value.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait FigureSource: Send + Sync {
    fn figure(&self) -> Figure;

    /// Reads the figure for the caller. A figure on data at units must filter with [`CallerScope::filter`], or it tells
    /// someone at one branch about the others.
    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error>;
}

/// Registry of every module's figures.
pub(crate) type FigureSources = Sources<dyn FigureSource>;

impl FigureSources {
    pub(crate) fn register(
        &self,
        module: &'static str,
        source: Arc<dyn FigureSource>,
    ) -> Result<(), Error> {
        self.add("figure", module, source.figure().id, source)
    }
}

/// One key figure of a module.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FigureView {
    /// `<module>.<name>`; never changes.
    #[schema(example = "organizations.pending_units")]
    pub id: String,
    /// What it is, in the language of `Accept-Language`.
    pub label: String,
    pub kind: FigureKind,
    /// `false`: the module failed or did not answer in time, so `count` and `amounts` are `null`; ask again later.
    pub available: bool,
    /// The number, for the kind `count`.
    pub count: Option<i64>,
    /// The totals, for the kind `money`: one per currency, by currency code; empty when there is nothing to add up.
    pub amounts: Option<Vec<FigureAmount>>,
    /// Screen id of the navigation that shows what the figure counts; `null` when the module names none.
    pub screen: Option<String>,
}

/// A total in one currency.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FigureAmount {
    /// In the smallest unit of the currency (cents for USD, dong for VND).
    pub amount_minor: i64,
    /// ISO 4217 code.
    pub currency: Currency,
}

/// Which units the figures cover.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FiguresQuery {
    /// The organization unit chosen; omitted: every unit you may see.
    pub(crate) org_id: Option<Uuid>,
    /// `subtree` (the default: `org_id` and the units below it) or `unit` (only `org_id`); needs `org_id`.
    pub(crate) scope: Option<String>,
}

#[derive(Clone)]
pub(crate) struct FiguresState {
    pub sources: FigureSources,
    pub entitlements: EntitlementsHandle,
    pub translations: Translations,
    /// Time limit of the sources of one request (`AUTOXIDE_SOURCE_TIMEOUT_MS`).
    pub timeout: Duration,
}

impl FiguresState {
    /// One page of the figures `principal` may see, by id, read for the units asked about. REST and MCP call this.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        query: &FiguresQuery,
        page: Result<PageRequest, Error>,
        language: Language,
    ) -> Result<Page<FigureView>, Error> {
        let mut problems = Vec::new();
        let units = units(query.org_id, query.scope.as_deref(), &mut problems);
        let page = match page {
            Ok(page) if problems.is_empty() => page,
            Ok(_) => return Err(Error::validation(problems)),
            // Mọi tham số sai báo một lần.
            Err(error) => return Err(problems.into_iter().fold(error, Error::with_field)),
        };
        let whole_tenant = match units {
            UnitScope::Accessible => true,
            UnitScope::Subtree(unit) => unit == root_of(tenant.id()),
            UnitScope::Unit(_) => false,
        };
        let mut gate =
            Gate::new(&self.entitlements, tenant, principal, units, TenantWide::HeldAtRoot);
        let mut allowed: Vec<(Entry<dyn FigureSource>, Figure)> = Vec::new();
        for entry in self.sources.all() {
            let figure = entry.source.figure();
            // Số của cả khách không phải số của đơn vị đang chọn: không hiện dưới tên đơn vị đó.
            if !figure.permission.is_scoped() && !whole_tenant {
                continue;
            }
            if gate.admits(entry.module, figure.permission).await? {
                allowed.push((entry, figure));
            }
        }
        // Danh mục số liệu nằm trong code, không trong database: cắt trang trong bộ nhớ, rồi chỉ đọc các số của trang.
        let Page { data: shown, pagination } =
            page_of(allowed, |(entry, _): &(Entry<dyn FigureSource>, _)| entry.id, &page)?;
        let asks = shown
            .iter()
            .map(|(entry, figure)| {
                let scope = CallerScope::new(tenant, principal, figure.permission, units);
                let kind = figure.kind;
                (entry.id, async move {
                    let value = entry.source.read(&scope).await?;
                    if value.kind() != kind {
                        return Err(Error::internal(
                            "the figure returned a value of another kind than it declares",
                        ));
                    }
                    Ok(value)
                })
            })
            .collect();
        let values = ask("figure", self.timeout, asks).await;
        let data = shown
            .iter()
            .zip(values)
            .map(|((_, figure), (_, value))| self.view(figure, value, language))
            .collect();
        Ok(Page { data, pagination })
    }

    fn view(&self, figure: &Figure, value: Option<FigureValue>, language: Language) -> FigureView {
        let available = value.is_some();
        let (count, amounts) = match value {
            None => (None, None),
            Some(FigureValue::Count(count)) => (Some(count), None),
            Some(FigureValue::Money(mut totals)) => {
                totals.sort_by_key(|(currency, _)| currency.code());
                let amounts = totals
                    .into_iter()
                    .map(|(currency, amount_minor)| FigureAmount { amount_minor, currency })
                    .collect();
                (None, Some(amounts))
            }
        };
        FigureView {
            id: figure.id.to_owned(),
            label: self.translations.describe(figure.label, language),
            kind: figure.kind,
            available,
            count,
            amounts,
            screen: figure.screen.map(str::to_owned),
        }
    }
}

pub(crate) fn routes(state: FiguresState) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(list_figures)).with_state(Arc::new(state))
}

/// List the key figures of the modules.
///
/// Any signed-in user; only the figures you have permission for (at `org_id` when given), counted over the
/// units you may see. A figure of the whole tenant needs its permission at the root unit and is left out when
/// `org_id` and `scope` choose less than the whole tenant. A figure whose permission needs a fresh sign-in
/// confirmation or two-step sign-in is left out until you give it. By id (`order=desc` reverses it); paged with `limit` / `cursor`; only the
/// figures of the page are read. A figure whose module failed or was too slow has `available: false`.
#[utoipa::path(
    get,
    path = "/figures",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_figures",
    security(("bearer" = [])),
    params(FiguresQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of figures, by id.", body = Page<FigureView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "`scope` is unknown or without `org_id`, or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_figures(
    State(state): State<Arc<FiguresState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Query(query): Query<FiguresQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<FigureView>, Error> {
    state.list(&tenant, &principal, &query, PageRequest::try_from(page), language).await
}

/// Which units, and which page of the figures (the query parameters of `GET /kernel/figures`).
#[derive(Debug, Default, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FiguresInput {
    /// The organization unit chosen; omitted: every unit you may see.
    #[serde(default)]
    org_id: Option<Uuid>,
    /// `subtree` (the default: `org_id` and the units below it) or `unit` (only `org_id`); needs `org_id`.
    #[serde(default)]
    scope: Option<String>,
    /// Maximum number of figures to return, 1 to 200. Defaults to 50.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    #[serde(default)]
    cursor: Option<String>,
    /// `asc` (by id, the default) or `desc`.
    #[serde(default)]
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    #[serde(default)]
    count: Option<bool>,
}

/// The MCP tool `kernel.list_figures`: calls exactly the function `GET /kernel/figures` calls.
pub(crate) fn tools(state: FiguresState) -> Vec<crate::mcp::Tool> {
    vec![
        crate::mcp::Tool::new(
            "list_figures",
            "List the key figures of the modules you have permission for (work waiting, totals), counted over the \
             units you may see or `org_id`. A figure with `available: false` could not be read now.",
            move |tenant: TenantContext, principal: Principal, input: FiguresInput| {
                let state = state.clone();
                async move {
                    let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .natural_page();
                    let query = FiguresQuery { org_id: input.org_id, scope: input.scope };
                    state.list(&tenant, &principal, &query, page, crate::mcp::language()).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}
