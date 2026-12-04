//! Commands that need a second person (maker-checker, step 54 P7). A module declares the command
//! (`Manifest::dual_control`) and calls [`second_person`] where it runs: the first call records an approval request
//! (`kind` `kernel.dual_control`) and the module answers that it waits; once another person holding the command's
//! approver permission approves it, the same caller sends the command again naming the request, and it runs once.
//! A command declared `above_threshold` needs a second person only for amounts at or above the tenant's threshold
//! for the currency — thresholds are data with an effective date (`PUT /api/v1/kernel/dual-control/thresholds`).

use super::*;

const THRESHOLDS: &str = "kernel_dual_control_thresholds";
/// Raising a threshold takes effect no sooner than this many hours later.
const LOOSEN_DELAY_HOURS: i64 = 24;

/// Event: a tenant set a threshold of a dual-control command (audit; raising one takes effect a day later at the
/// earliest, so others can see it coming).
pub(crate) const THRESHOLD_SET: EventInfo = EventInfo::of::<ThresholdSet>(
    "A threshold of a command that needs a second person was set (`command`, `currency`, `amount_minor`, \
     `effective_from`).",
);

/// Payload of `kernel.dual_control_threshold_set`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct ThresholdSet {
    command: String,
    currency: String,
    amount_minor: i64,
    effective_from: Timestamp,
}

impl crate::event::Event for ThresholdSet {
    const NAME: &'static str = "kernel.dual_control_threshold_set";
}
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
    /// The approval requests the caller names when sending the command again (header `Autoxide-Approval`, read with
    /// [`NamedApprovals`](super::NamedApprovals)); one of them must be this run's approved request.
    pub approvals: Vec<Uuid>,
    /// The unit of the record the command acts on: the person who decides must hold the approver permission there
    /// (or above). `None`: at the root of the tenant.
    pub unit: Option<crate::tenancy::OrgId>,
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
            approvals: Vec::new(),
            unit: None,
        }
    }

    /// The unit of the record the command acts on.
    #[must_use]
    pub fn unit(mut self, unit: crate::tenancy::OrgId) -> Self {
        self.unit = Some(unit);
        self
    }

    /// The amount of the run (minor units) in `currency`.
    #[must_use]
    pub fn amount(mut self, minor: i64, currency: crate::money::Currency) -> Self {
        self.amount = Some((minor, currency));
        self
    }

    /// The approval requests named by the caller ([`NamedApprovals`](super::NamedApprovals)).
    #[must_use]
    pub fn approvals(mut self, approvals: impl IntoIterator<Item = Uuid>) -> Self {
        self.approvals = approvals.into_iter().collect();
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
/// unused request for exactly this run by this caller (409 `kernel.approval_invalid`). Answer
/// [`SecondPerson::Pending`] with [`waiting`](super::waiting).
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
    let reference = reference_of(principal, &check);
    for id in &check.approvals {
        let id = *id;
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
    }
    // Yêu cầu của đúng lần chạy này còn chờ: trả nó, không tạo thêm (gửi lại nhiều lần không làm ngập hộp duyệt; gửi
    // lại sớm khi người thứ hai chưa duyệt vẫn là "chờ", không phải lỗi).
    let waiting = SqlQuery::select()
        .column(Alias::new("id"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("kind")).eq(KIND))
        .and_where(Expr::col(Alias::new("reference")).eq(reference.clone()))
        .and_where(Expr::col(Alias::new("requested_by")).eq(principal.user_id()))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(now()))
        .order_by(Alias::new("id"), Order::Asc)
        .limit(1)
        .to_owned();
    if let Some(row) = via.query_one(&waiting).await? {
        return Ok(SecondPerson::Pending(row.try_get::<Uuid>("", "id")?));
    }
    if !check.approvals.is_empty() {
        return Err(Error::conflict(
            "kernel.approval_invalid",
            "The `Autoxide-Approval` header names no approved request for exactly this \
             command (same method, address and body) by you: it may be pending, rejected, \
             expired, already used, or for another command.",
        ));
    }
    // Người duyệt phải có permission duyệt ở nút của bản ghi (hay cao hơn), không chỉ ở một nhánh nào đó.
    let unit = check.unit.unwrap_or_else(|| crate::tenancy::root_of(tenant.id()));
    let reach = Principal::with_grants(
        principal.user_id(),
        [(
            declared.approver().to_owned(),
            crate::access::Grant::new(unit, crate::access::Scope::Subtree),
        )],
    )
    .in_tenant(tenant.id());
    let request = NewApproval::new(
        KIND,
        reference,
        check.summary,
        principal.user_id(),
        vec![declared.approver().to_owned()],
    )
    .reach(&reach);
    Ok(SecondPerson::Pending(raise(connection, tenant, request).await?))
}

// Mã tham chiếu của một lần chạy: tên lệnh + băm của tham chiếu, số tiền và credential của người gọi (vừa cột 128 ký
// tự, không lộ nội dung) — bản đã duyệt cho 1 triệu không dùng được cho 100 triệu, hay qua key khác của cùng người.
fn reference_of(principal: &Principal, check: &SecondPersonCheck) -> String {
    let amount = check.amount.map(|(minor, currency)| format!("{minor} {}", currency.code()));
    let credential = principal.credential_id().map(|id| id.to_string());
    let material = format!(
        "{}\n{}\n{}",
        check.reference,
        amount.unwrap_or_default(),
        credential.unwrap_or_default()
    );
    format!("{}:{}", check.command, crate::secret::sha256(&material))
}

// Ngưỡng đang có hiệu lực của `command` cho `currency` (đơn vị nhỏ nhất); `None`: chưa đặt.
/// The lowest of the threshold in force now and every threshold set to take effect later, for `command` in `currency`;
/// locks those rows (`FOR UPDATE`) in `transaction`.
async fn lowest_threshold(
    connection: &crate::db::Via<'_>,
    tenant: &TenantContext,
    command: &str,
    currency: &str,
) -> Result<Option<i64>, Error> {
    let now = now();
    let select = SqlQuery::select()
        .columns([Alias::new("amount_minor"), Alias::new("effective_from")])
        .from(Alias::new(THRESHOLDS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("command")).eq(command))
        .and_where(Expr::col(Alias::new("currency")).eq(currency))
        .order_by(Alias::new("effective_from"), Order::Desc)
        .order_by(Alias::new("created_at"), Order::Desc)
        .order_by(Alias::new("id"), Order::Desc)
        .lock(sea_orm::sea_query::LockType::Update)
        .to_owned();
    let mut lowest: Option<i64> = None;
    let mut seen_current = false;
    for row in connection.query_all(&select).await? {
        let amount: i64 = row.try_get("", "amount_minor")?;
        let from: Timestamp = row.try_get("", "effective_from")?;
        // Hẹn sau: mọi bản. Đang hiệu lực: chỉ bản mới nhất (thứ tự như `current_threshold`).
        if from > now || !seen_current {
            seen_current |= from <= now;
            lowest = Some(lowest.map_or(amount, |lowest| Ord::min(lowest, amount)));
        }
    }
    Ok(lowest)
}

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
        // Hai giá trị cùng ngày hiệu lực: bản ghi sau thắng, như nhau trên hai database.
        .order_by(Alias::new("created_at"), Order::Desc)
        .order_by(Alias::new("id"), Order::Desc)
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
    principal.require_at_root(&crate::tenancy::SETTINGS_MANAGE)?;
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
        .order_by(Alias::new("created_at"), Order::Desc)
        .order_by(Alias::new("id"), Order::Desc)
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
/// at `effective_from` (a raise needs `effective_from` at least 24 hours ahead, otherwise 422); earlier values stay for the past. The
/// change is kept with its author and records the event `kernel.dual_control_threshold_set` (audit).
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
    // Ngưỡng của cả khách: chỉ người có quyền ở nút gốc, vừa xác nhận lại danh tính.
    principal.require_at_root(&crate::tenancy::SETTINGS_MANAGE)?;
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
    // Nới (ngưỡng cao hơn ngưỡng đang hiệu lực, hay cao hơn một ngưỡng đã hẹn — xoá tác dụng của lần siết đang chờ)
    // là bớt kiểm soát hai người: chỉ có hiệu lực sau ít nhất 24 giờ, để người khác kịp thấy (event, hộp việc) — một
    // người không tự nâng ngưỡng rồi tự làm ngay. Đặt lần đầu (chưa có ngưỡng nào: lệnh chưa đòi người thứ hai) là siết.
    // Đọc trong transaction ghi, khoá các ngưỡng của lệnh + tiền tệ: hai người đặt cùng lúc thì người sau thấy bản trước.
    let transaction = tenant.database().begin_write().await?;
    if let Ok(currency) = &currency {
        let raw = crate::db::Raw::of(&transaction);
        let via = crate::db::Via::of(&raw);
        let lowest = lowest_threshold(&via, &tenant, &input.command, currency.code()).await?;
        let loosens = lowest.is_some_and(|lowest| input.amount_minor > lowest);
        if loosens && effective_from < now + SignedDuration::from_hours(LOOSEN_DELAY_HOURS) {
            problems.push(
                FieldError::new(
                    "effective_from",
                    "too_soon",
                    "must be at least {hours} hours from now when raising a threshold",
                )
                .with_param("hours", LOOSEN_DELAY_HOURS),
            );
        }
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
    transaction.execute(&insert).await?;
    let event = ThresholdSet {
        command: input.command.clone(),
        currency: currency.code().to_owned(),
        amount_minor: input.amount_minor,
        effective_from,
    };
    state
        .outbox
        .record(
            &crate::db::Raw::of(&transaction),
            &tenant,
            Actor::from(&principal),
            Some(format!("kernel.dual_control:{}", input.command)),
            &event,
        )
        .await?;
    transaction.commit().await?;
    tracing::info!(command = %input.command, currency = currency.code(), "dual-control threshold set");
    let view = views(&state, &tenant)
        .await?
        .into_iter()
        .find(|view| view.command == input.command)
        .ok_or_else(|| Error::internal("a dual-control command disappeared"))?;
    Ok(Data { data: view })
}
