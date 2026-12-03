//! Commands that need a second person (maker-checker, step 54 P7). A module declares the command
//! (`Manifest::dual_control`) and calls [`second_person`] where it runs: the first call records an approval request
//! (`kind` `kernel.dual_control`) and the module answers that it waits; once another person holding the command's
//! approver permission approves it, the same caller sends the command again naming the request, and it runs once.
//! A command declared `above_threshold` needs a second person only for amounts at or above the tenant's threshold
//! for the currency — thresholds are data with an effective date (`PUT /api/v1/kernel/dual-control/thresholds`).

use super::*;

const THRESHOLDS: &str = "kernel_dual_control_thresholds";
// Loại yêu cầu duyệt của lệnh hai người.
pub(super) const KIND: &str = "kernel.dual_control";

/// One run of a dual-control command, for [`second_person`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SecondPersonCheck {
    /// The declared command, e.g. `orders.refund`.
    pub command: &'static str,
    /// What exactly is done (e.g. the order id and the amount): an approval lets only this run, by this caller.
    pub reference: String,
    /// What is asked, for the person who decides.
    pub summary: String,
    /// The amount in minor units and its currency, for a command declared `above_threshold`.
    pub amount: Option<(i64, crate::money::Currency)>,
    /// The approval request the caller names when sending the command again (header `Autoxide-Approval`).
    pub approval: Option<Uuid>,
}

impl SecondPersonCheck {
    /// A run of `command` on `reference`, described by `summary`.
    pub fn new(
        command: &'static str,
        reference: impl Into<String>,
        summary: impl Into<String>,
    ) -> Self {
        SecondPersonCheck {
            command,
            reference: reference.into(),
            summary: summary.into(),
            amount: None,
            approval: None,
        }
    }

    /// The amount of the run (minor units) in `currency`.
    #[must_use]
    pub fn amount(mut self, minor: i64, currency: crate::money::Currency) -> Self {
        self.amount = Some((minor, currency));
        self
    }

    /// The approval request named by the caller.
    #[must_use]
    pub fn approval(mut self, approval: Option<Uuid>) -> Self {
        self.approval = approval;
        self
    }
}

/// What [`second_person`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SecondPerson {
    /// One person is enough (below the threshold, or no threshold set): run it.
    NotNeeded,
    /// Another person approved this exact run; the approval is now used: run it.
    Approved,
    /// An approval request was recorded (its id): do not run; answer that it waits for a second person.
    Pending(Uuid),
}

/// Decides whether this run of `check.command` by `principal` may proceed, in the module's write transaction
/// `connection`. Errors: the command was not declared (a programming error), or `check.approval` names no approved,
/// unused request for exactly this run by this caller (409 `kernel.approval_invalid`).
pub async fn second_person<E: crate::db::Executor + ?Sized>(
    connection: &E,
    tenant: &TenantContext,
    catalog: &crate::access::PermissionCatalog,
    principal: &Principal,
    check: SecondPersonCheck,
) -> Result<SecondPerson, Error> {
    let Some(declared) = catalog.dual_control(check.command) else {
        return Err(Error::internal(format!(
            "dual-control command `{}` is not declared in a manifest",
            check.command
        )));
    };
    let via = crate::db::Via::of(connection);
    if declared.has_threshold() {
        let Some((minor, currency)) = check.amount else {
            return Err(Error::internal(format!(
                "dual-control command `{}` has a threshold: pass the amount",
                check.command
            )));
        };
        let threshold = current_threshold(&via, tenant, check.command, currency.code()).await?;
        if threshold.is_none_or(|threshold| minor < threshold) {
            return Ok(SecondPerson::NotNeeded);
        }
    }
    let reference = reference_of(check.command, &check.reference);
    if let Some(id) = check.approval {
        let update = SqlQuery::update()
            .table(Alias::new(TABLE))
            .value(Alias::new("status"), "used")
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("kind")).eq(KIND))
            .and_where(Expr::col(Alias::new("reference")).eq(reference.clone()))
            .and_where(Expr::col(Alias::new("requested_by")).eq(principal.user_id()))
            .and_where(Expr::col(Alias::new("status")).eq("approved"))
            .and_where(Expr::col(Alias::new("expires_at")).gt(now()))
            .to_owned();
        if via.execute(&update).await?.rows_affected() == 1 {
            return Ok(SecondPerson::Approved);
        }
        return Err(Error::conflict(
            "kernel.approval_invalid",
            "The `Autoxide-Approval` header names no approved request for exactly this \
             command (same method, address and body) by you: it may be pending, rejected, \
             expired, already used, or for another command.",
        ));
    }
    let request = NewApproval::new(
        KIND,
        reference,
        check.summary,
        principal.user_id(),
        vec![declared.approver().to_owned()],
    );
    Ok(SecondPerson::Pending(raise(connection, tenant, request).await?))
}

// Mã tham chiếu của một lần chạy: tên lệnh + băm của `reference` (vừa cột 128 ký tự, không lộ nội dung).
fn reference_of(command: &str, reference: &str) -> String {
    format!("{command}:{}", crate::secret::sha256(reference))
}

// Ngưỡng đang có hiệu lực của `command` cho `currency` (đơn vị nhỏ nhất); `None`: chưa đặt.
async fn current_threshold(
    connection: &crate::db::Via<'_>,
    tenant: &TenantContext,
    command: &str,
    currency: &str,
) -> Result<Option<i64>, Error> {
    let select = SqlQuery::select()
        .column(Alias::new("amount_minor"))
        .from(Alias::new(THRESHOLDS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("command")).eq(command))
        .and_where(Expr::col(Alias::new("currency")).eq(currency))
        .and_where(Expr::col(Alias::new("effective_from")).lte(now()))
        .order_by(Alias::new("effective_from"), Order::Desc)
        .limit(1)
        .to_owned();
    match connection.query_one(&select).await? {
        Some(row) => Ok(Some(row.try_get("", "amount_minor")?)),
        None => Ok(None),
    }
}

/// A dual-control command and its thresholds.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DualControlView {
    /// The command, e.g. `orders.refund`.
    command: String,
    /// What it does.
    description: String,
    /// The permission of the second person.
    approver: String,
    /// `true`: only amounts at or above the threshold of their currency need a second person (none set: one person
    /// is enough). `false`: every run needs a second person.
    above_threshold: bool,
    /// Every threshold set, newest effective date first per currency (including ones taking effect later).
    thresholds: Vec<ThresholdView>,
}

/// A threshold from a date on.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ThresholdView {
    #[schema(example = "VND")]
    currency: String,
    /// Amounts at or above this, in minor units, need a second person.
    #[schema(example = 10_000_000)]
    amount_minor: i64,
    effective_from: Timestamp,
    created_by: Option<Uuid>,
}

/// A threshold to set.
#[derive(Debug, Clone, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThresholdRequest {
    /// A command declared with a threshold (see `GET /api/v1/kernel/dual-control`).
    #[schema(example = "orders.refund")]
    command: String,
    /// ISO 4217 code.
    #[schema(example = "VND")]
    currency: String,
    /// Amounts at or above this, in minor units, need a second person (0: every amount).
    #[schema(example = 10_000_000)]
    amount_minor: i64,
    /// From when (default: now). A later date schedules a change; the past is not rewritten.
    effective_from: Option<Timestamp>,
}

/// List the commands that need a second person, with their thresholds.
///
/// Requires `kernel.settings.manage`. In command-name order (`order=desc` reverses it).
#[utoipa::path(
    get,
    path = "/dual-control",
    extensions(("x-permissions" = json!(["kernel.settings.manage"]))),
    operation_id = "list_dual_control",
    security(("bearer" = [])),
    params(crate::pagination::PageQuery),
    responses(
        (status = 200, description = "One page of declared commands.", body = crate::pagination::Page<DualControlView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.settings.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; code `validation_failed`.", body = Problem),
    )
)]
pub(super) async fn list_dual_control(
    State(state): State<Arc<ApprovalsState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<crate::pagination::PageQuery>,
) -> Result<crate::pagination::Page<DualControlView>, Error> {
    principal.require(&crate::tenancy::SETTINGS_MANAGE)?;
    let page = crate::pagination::PageRequest::try_from(page)?;
    let views = views(&state, &tenant).await?;
    crate::pagination::page_of(views, |view| view.command.clone(), &page)
}

async fn views(
    state: &ApprovalsState,
    tenant: &TenantContext,
) -> Result<Vec<DualControlView>, Error> {
    let Some(catalog) = &state.permissions else { return Ok(Vec::new()) };
    let select = SqlQuery::select()
        .columns([
            Alias::new("command"),
            Alias::new("currency"),
            Alias::new("amount_minor"),
            Alias::new("effective_from"),
            Alias::new("created_by"),
        ])
        .from(Alias::new(THRESHOLDS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .order_by(Alias::new("currency"), Order::Asc)
        .order_by(Alias::new("effective_from"), Order::Desc)
        .to_owned();
    let rows = tenant.database().read().query_all(&select).await?;
    let mut thresholds: Vec<(String, ThresholdView)> = Vec::with_capacity(rows.len());
    for row in rows {
        let command: String = row.try_get("", "command")?;
        thresholds.push((
            command,
            ThresholdView {
                currency: row.try_get("", "currency")?,
                amount_minor: row.try_get("", "amount_minor")?,
                effective_from: row.try_get("", "effective_from")?,
                created_by: row.try_get("", "created_by")?,
            },
        ));
    }
    Ok(catalog
        .dual_controls()
        .iter()
        .map(|declared| DualControlView {
            command: declared.command().to_owned(),
            description: declared.description().to_owned(),
            approver: declared.approver().to_owned(),
            above_threshold: declared.has_threshold(),
            thresholds: thresholds
                .iter()
                .filter(|(command, _)| command == declared.command())
                .map(|(_, view)| view.clone())
                .collect(),
        })
        .collect())
}

/// Set the threshold of a dual-control command for a currency.
///
/// Requires `kernel.settings.manage` and a recent confirmation of who you are (step-up). The new value takes effect
/// at `effective_from`; earlier values stay for the past. Emits nothing else: the change is kept with its author.
#[utoipa::path(
    put,
    path = "/dual-control/thresholds",
    extensions(("x-permissions" = json!(["kernel.settings.manage"])), ("x-approval" = json!("agent"))),
    operation_id = "set_dual_control_threshold",
    security(("bearer" = [])),
    request_body = ThresholdRequest,
    responses(
        (status = 200, description = "The command with its thresholds after the change.", body = Data<DualControlView>),
        (status = 401, description = "Not signed in, or no recent confirmation (code `step_up_required`).", body = Problem),
        (status = 403, description = "Missing permission `kernel.settings.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "Unknown command, a command without threshold, unknown currency, a negative amount, or an effective date in the past; see `errors`.", body = Problem),
    )
)]
pub(super) async fn set_threshold(
    State(state): State<Arc<ApprovalsState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ThresholdRequest>,
) -> Result<Data<DualControlView>, Error> {
    principal.require(&crate::tenancy::SETTINGS_MANAGE)?;
    principal.require_fresh(&crate::tenancy::SETTINGS_MANAGE)?;
    let now = now();
    let mut problems = Vec::new();
    let declared =
        state.permissions.as_ref().and_then(|catalog| catalog.dual_control(&input.command));
    if !declared.is_some_and(|declared| declared.has_threshold()) {
        problems.push(FieldError::new(
            "command",
            "unknown",
            "must be a dual-control command with a threshold",
        ));
    }
    let currency = crate::money::Currency::parse(&input.currency);
    if currency.is_err() {
        problems.push(FieldError::new("currency", "invalid", "must be an ISO 4217 currency code"));
    }
    if input.amount_minor < 0 {
        problems.push(FieldError::new("amount_minor", "range", "must not be negative"));
    }
    let effective_from = input.effective_from.unwrap_or(now);
    if effective_from < now - SignedDuration::from_mins(1) {
        problems.push(FieldError::new("effective_from", "past", "must not be in the past"));
    }
    let (Ok(currency), true) = (currency, problems.is_empty()) else {
        return Err(Error::validation(problems));
    };
    let insert = SqlQuery::insert()
        .into_table(Alias::new(THRESHOLDS))
        .columns([
            "id",
            "tenant_id",
            "command",
            "currency",
            "amount_minor",
            "effective_from",
            "created_by",
            "created_at",
        ])
        .values_panic([
            Uuid::now_v7().into(),
            tenant.id().as_uuid().into(),
            input.command.clone().into(),
            currency.code().into(),
            input.amount_minor.into(),
            effective_from.into(),
            principal.user_id().into(),
            now.into(),
        ])
        .to_owned();
    tenant.database().write().execute(&insert).await?;
    tracing::info!(command = %input.command, currency = currency.code(), "dual-control threshold set");
    let view = views(&state, &tenant)
        .await?
        .into_iter()
        .find(|view| view.command == input.command)
        .ok_or_else(|| Error::internal("a dual-control command disappeared"))?;
    Ok(Data { data: view })
}
