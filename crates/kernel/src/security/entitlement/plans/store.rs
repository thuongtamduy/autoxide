//! Plans and assignments: create, change, delete a plan; put a tenant on a plan or take it off. Every write
//! takes the same transaction lock (`kernel.plans`), so a plan is never deleted while a tenant is being put
//! on it, and records an event under the platform tenant in the same transaction.

use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::rows::{PlanRow, TenantPlanRow};
use super::view::{
    Levels, NewPlan, Plan, PlanChanges, PlanSummary, TenantPlanInput, TenantPlanStatus,
    decode_limits, decode_plan, encode,
};
use super::{EVERY, PlanService};
use crate::db::{Queries as _, TenantKey};
use crate::error::{Error, FieldError};
use crate::event::{Actor, Event, EventInfo};
use crate::pagination::{Page, PageRequest};
use crate::tenancy::admin::TenantRow;
use crate::tenancy::{DEFAULT_TENANT, TenantId, TenantStatus};
use crate::time::Timestamp;

pub(crate) const PLAN_CHANGED: EventInfo =
    EventInfo::of::<PlanChanged>("A plan was created, changed or deleted (`before`, `after`).");
pub(crate) const TENANT_PLAN_CHANGED: EventInfo = EventInfo::of::<TenantPlanChanged>(
    "A tenant was put on a plan, its own limit levels changed, or it was taken off its plan.",
);

/// Lock key every plan and assignment write takes.
pub(super) const LOCK: &str = "kernel.plans";

/// Most limit keys in one plan or one tenant's overrides.
const MAX_LEVELS: usize = 500;

/// Payload of `kernel.plan_changed`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PlanChanged {
    /// The plan before the change; `null` when it was created.
    before: Option<Plan>,
    /// The plan after the change; `null` when it was deleted.
    after: Option<Plan>,
}

impl Event for PlanChanged {
    const NAME: &'static str = "kernel.plan_changed";
}

/// A tenant's plan, as `kernel.tenant_plan_changed` records it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct Assignment {
    plan: PlanSummary,
    /// The tenant's own levels replacing the plan's.
    #[schema(value_type = std::collections::BTreeMap<String, Option<i64>>)]
    limits: Levels,
}

/// Payload of `kernel.tenant_plan_changed`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TenantPlanChanged {
    tenant_id: Uuid,
    /// The assignment before; `null` when the tenant had none.
    before: Option<Assignment>,
    /// The assignment after; `null` when the tenant was taken off its plan.
    after: Option<Assignment>,
}

impl Event for TenantPlanChanged {
    const NAME: &'static str = "kernel.tenant_plan_changed";
}

/// `plan_not_found` (404).
fn plan_not_found(plan: &str) -> Error {
    Error::not_found("plan_not_found", "There is no plan `{plan}`.")
        .with_param("plan", plan.to_owned())
}

/// `plan_code_taken` (409).
fn plan_code_taken(code: &str) -> Error {
    Error::conflict("plan_code_taken", "Another plan already has the code `{code}`; pick another.")
        .with_param("code", code.to_owned())
}

/// `plan_in_use` (409).
fn plan_in_use(code: &str) -> Error {
    Error::conflict(
        "plan_in_use",
        "Tenants are on the plan `{code}`; put them on another plan before deleting it.",
    )
    .with_param("code", code.to_owned())
}

/// `plan_platform_tenant` (409).
fn platform_tenant() -> Error {
    Error::conflict(
        "plan_platform_tenant",
        "The platform tenant is never limited and cannot be put on a plan.",
    )
}

fn is_code(code: &str) -> bool {
    (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn subject(id: Uuid) -> String {
    format!("kernel.plan:{id}")
}

fn summary(plan: &Plan) -> PlanSummary {
    PlanSummary { id: plan.id, code: plan.code.clone(), name: plan.name.clone() }
}

impl PlanService {
    /// Problems of a list of modules (`field` = `modules`) or features (`features`).
    fn check_names(
        &self,
        field: &'static str,
        names: &[String],
        known: impl Fn(&str) -> bool,
        problems: &mut Vec<FieldError>,
    ) {
        if names.len() > MAX_LEVELS {
            problems.push(FieldError::new(field, "length", "must list at most 500 names"));
        }
        for name in names {
            if name != EVERY && !known(name) {
                problems.push(
                    FieldError::new(
                        field,
                        "unknown",
                        "`{name}` is not declared by this installation; list names from `GET /api/v1/kernel/modules`, or `*`",
                    )
                    .with_param("name", name),
                );
            }
        }
    }

    /// Problems of limit levels (`field` = `limits`).
    fn check_levels(&self, levels: &Levels, problems: &mut Vec<FieldError>) {
        if levels.len() > MAX_LEVELS {
            problems.push(FieldError::new("limits", "length", "must set at most 500 limits"));
        }
        for (key, level) in levels {
            if self.catalog.limit(key).is_none() {
                problems.push(
                    FieldError::new(
                        "limits",
                        "unknown",
                        "`{key}` is not a limit this installation declares; see `GET /api/v1/kernel/modules`",
                    )
                    .with_param("key", key),
                );
            }
            if level.is_some_and(|level| level < 0) {
                problems.push(
                    FieldError::new(
                        "limits",
                        "range",
                        "the level of `{key}` must be 0 or more, or `null` for unlimited",
                    )
                    .with_param("key", key),
                );
            }
        }
    }

    fn check_plan(
        &self,
        modules: &[String],
        features: &[String],
        levels: &Levels,
        problems: &mut Vec<FieldError>,
    ) {
        let catalog = &self.catalog;
        self.check_names("modules", modules, |name| catalog.modules().contains(&name), problems);
        self.check_names("features", features, |key| catalog.feature(key).is_some(), problems);
        self.check_levels(levels, problems);
    }

    /// One page of plans, oldest first unless `order=desc`.
    pub(crate) async fn list_plans(&self, page: &PageRequest) -> Result<Page<Plan>, Error> {
        let found = self.plane().read().find::<PlanRow>().page(PlanRow::ID, page).await?;
        let data = found.data.into_iter().map(decode_plan).collect::<Result<Vec<_>, _>>()?;
        Ok(Page { data, pagination: found.pagination })
    }

    /// A plan by id or code.
    pub(crate) async fn get_plan(&self, id_or_code: &str) -> Result<Plan, Error> {
        let plane = self.plane();
        let read = plane.read_latest();
        let query = read.find::<PlanRow>();
        let found = match id_or_code.parse::<Uuid>() {
            Ok(id) => query.filter(PlanRow::ID.eq(id)).one().await?,
            Err(_) => query.filter(PlanRow::CODE.eq(id_or_code.to_owned())).one().await?,
        };
        decode_plan(found.ok_or_else(|| plan_not_found(id_or_code))?)
    }

    /// Creates a plan.
    pub(crate) async fn create_plan(&self, actor: Actor, input: NewPlan) -> Result<Plan, Error> {
        let code = input.code.trim().to_owned();
        let name = input.name.trim().to_owned();
        let modules = input.modules.unwrap_or_else(|| vec![EVERY.to_owned()]);
        let features = input.features.unwrap_or_else(|| vec![EVERY.to_owned()]);
        let mut problems = Vec::new();
        if !is_code(&code) {
            problems.push(FieldError::new(
                "code",
                "invalid",
                "must be 1 to 64 lower-case letters, digits, `_` and `-`",
            ));
        }
        if name.is_empty() {
            problems.push(FieldError::new("name", "length", "must be 1 to 200 characters long"));
        }
        self.check_plan(&modules, &features, &input.limits, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let now = Timestamp::now();
        let row = PlanRow {
            id: Uuid::now_v7(),
            code: code.clone(),
            name,
            is_default: input.is_default,
            modules: encode(&modules)?,
            features: encode(&features)?,
            limits: encode(&input.limits)?,
            created_at: now,
            updated_at: now,
        };
        let plane = self.plane();
        let tx = plane.begin_write().await?;
        tx.lock_key(LOCK).await?;
        let taken = tx.find::<PlanRow>().filter(PlanRow::CODE.eq(code.clone())).exists().await?;
        if taken {
            return Err(plan_code_taken(&code));
        }
        if row.is_default {
            // Gói mặc định cũ cũng là bản ghi vừa đổi: `ETag` của nó đổi theo.
            tx.update::<PlanRow>()
                .set(PlanRow::IS_DEFAULT, false)
                .set(PlanRow::UPDATED_AT, now)
                .filter(PlanRow::IS_DEFAULT.eq(true))
                .exec()
                .await?;
        }
        tx.insert(row.clone()).exec().await?;
        let plan = decode_plan(row)?;
        let event = PlanChanged { before: None, after: Some(plan.clone()) };
        self.record(&tx.transaction, actor, subject(plan.id), &event).await?;
        tx.commit().await?;
        self.cache.clear();
        if plan.is_default {
            self.reconcile_soon();
        }
        tracing::info!(plan = %plan.code, "plan created");
        Ok(plan)
    }

    /// Changes plan `id_or_code`; `expected`: the version read (`If-Match`).
    pub(crate) async fn update_plan(
        &self,
        actor: Actor,
        id_or_code: &str,
        changes: PlanChanges,
        expected: Option<Timestamp>,
    ) -> Result<Plan, Error> {
        let before = self.get_plan(id_or_code).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(crate::version::changed());
        }
        let before_default = before.is_default;
        let mut after = before.clone();
        let mut problems = Vec::new();
        if let Some(name) = changes.name {
            after.name = name.trim().to_owned();
            if after.name.is_empty() {
                problems.push(FieldError::new(
                    "name",
                    "length",
                    "must be 1 to 200 characters long",
                ));
            }
        }
        if let Some(is_default) = changes.is_default {
            after.is_default = is_default;
        }
        // Chỉ kiểm phần được gửi: gói còn khoá của module đã gỡ vẫn đổi được tên.
        let catalog = &self.catalog;
        if let Some(modules) = changes.modules {
            self.check_names(
                "modules",
                &modules,
                |name| catalog.modules().contains(&name),
                &mut problems,
            );
            after.modules = modules;
        }
        if let Some(features) = changes.features {
            self.check_names(
                "features",
                &features,
                |key| catalog.feature(key).is_some(),
                &mut problems,
            );
            after.features = features;
        }
        if let Some(limits) = changes.limits {
            self.check_levels(&limits, &mut problems);
            after.limits = limits;
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        after.updated_at = Timestamp::now();
        let plane = self.plane();
        let tx = plane.begin_write().await?;
        tx.lock_key(LOCK).await?;
        if after.is_default && !before.is_default {
            tx.update::<PlanRow>()
                .set(PlanRow::IS_DEFAULT, false)
                .set(PlanRow::UPDATED_AT, after.updated_at)
                .filter(PlanRow::IS_DEFAULT.eq(true))
                .exec()
                .await?;
        }
        // Đúng phiên bản đã đọc (điều kiện nằm trong `UPDATE`): hai người sửa cùng lúc không đè nhau.
        let updated = tx
            .update::<PlanRow>()
            .set(PlanRow::NAME, after.name.clone())
            .set(PlanRow::IS_DEFAULT, after.is_default)
            .set(PlanRow::MODULES, encode(&after.modules)?)
            .set(PlanRow::FEATURES, encode(&after.features)?)
            .set(PlanRow::LIMITS, encode(&after.limits)?)
            .set(PlanRow::UPDATED_AT, after.updated_at)
            .filter(PlanRow::ID.eq(before.id))
            .filter(PlanRow::UPDATED_AT.eq(before.updated_at))
            .exec()
            .await?;
        if updated == 0 {
            return Err(crate::version::changed());
        }
        let event = PlanChanged { before: Some(before), after: Some(after.clone()) };
        self.record(&tx.transaction, actor, subject(after.id), &event).await?;
        tx.commit().await?;
        self.cache.clear();
        if after.is_default && !before_default {
            self.reconcile_soon();
        }
        tracing::info!(plan = %after.code, "plan changed");
        Ok(after)
    }

    /// Deletes plan `id_or_code`; refused while a tenant is on it (the default plan can be deleted: tenants
    /// without a plan are then unlimited). `expected`: the version read (`If-Match`).
    pub(crate) async fn delete_plan(
        &self,
        actor: Actor,
        id_or_code: &str,
        expected: Option<Timestamp>,
    ) -> Result<Uuid, Error> {
        let plan = self.get_plan(id_or_code).await?;
        if expected.is_some_and(|expected| expected != plan.updated_at) {
            return Err(crate::version::changed_with(&plan, plan.updated_at));
        }
        // Khách đã xoá / đã gộp / bỏ dở còn dòng gán gói này (gộp khách để lại dòng): gỡ trước, chúng không còn "dùng"
        // gói.
        self.forget_gone(Some(plan.id)).await?;
        let plane = self.plane();
        let tx = plane.begin_write().await?;
        // Khoá trước khi xét "còn khách dùng": lần gán gói đang chạy phải xong (hay chờ) trước, không chen giữa.
        tx.lock_key(LOCK).await?;
        let used = plane
            .sweep_all_tenants(&super::ledger::UPKEEP)?
            .read_latest()
            .find::<TenantPlanRow>()
            .filter(TenantPlanRow::PLAN_ID.eq(plan.id))
            .exists()
            .await?;
        if used {
            return Err(plan_in_use(&plan.code));
        }
        // Mọi lần ghi gói giữ cùng khoá: bản đọc ở đây là bản sẽ bị xoá (và là bản event ghi lại).
        let found = tx.find::<PlanRow>().filter(PlanRow::ID.eq(plan.id)).one().await?;
        let plan = decode_plan(found.ok_or_else(|| plan_not_found(id_or_code))?)?;
        if expected.is_some_and(|expected| expected != plan.updated_at) {
            return Err(crate::version::changed_with(&plan, plan.updated_at));
        }
        tx.delete::<PlanRow>().filter(PlanRow::ID.eq(plan.id)).exec().await?;
        let event = PlanChanged { before: Some(plan.clone()), after: None };
        self.record(&tx.transaction, actor, subject(plan.id), &event).await?;
        tx.commit().await?;
        self.cache.clear();
        tracing::info!(plan = %plan.code, "plan deleted");
        Ok(plan.id)
    }

    /// Tenant `id_or_slug`, which must exist and be neither deleted nor merged into another tenant (an `abandoned`
    /// tenant is found: its plan can be read and taken off, [`Self::assign`] refuses it).
    pub(crate) async fn tenant(&self, id_or_slug: &str) -> Result<TenantId, Error> {
        let plane = self.plane();
        let read = plane.read();
        let query = read.find::<TenantRow>();
        let found = match id_or_slug.parse::<Uuid>() {
            Ok(id) => query.filter(TenantRow::ID.eq(id)).one().await?,
            Err(_) => query.filter(TenantRow::SLUG.eq(id_or_slug.to_owned())).one().await?,
        };
        match found {
            // Khách đã xoá hay đã gộp vào khách khác không nhận gói nữa (job bảo trì gỡ gói của họ).
            Some(row)
                if row.status != TenantStatus::Deleted.as_str()
                    && row.status != TenantStatus::Merged.as_str() =>
            {
                Ok(TenantId::from_uuid(row.id))
            }
            _ => Err(crate::tenancy::errors::tenant_not_found(id_or_slug)),
        }
    }

    /// The assignment of `tenant` as an event records it.
    async fn described(&self, row: Option<&TenantPlanRow>) -> Result<Option<Assignment>, Error> {
        let Some(row) = row else { return Ok(None) };
        let (_, set) = self.plan_set(true).await?;
        let plan = set.plans.get(&row.plan_id).map(summary).unwrap_or(PlanSummary {
            id: row.plan_id,
            code: String::new(),
            name: String::new(),
        });
        Ok(Some(Assignment { plan, limits: decode_limits(&row.limits)? }))
    }

    /// Puts `tenant` on a plan with its own limit levels, then reconciles its usage (a tenant that was unlimited
    /// had no ledger).
    pub(crate) async fn assign(
        &self,
        actor: Actor,
        tenant: TenantId,
        input: TenantPlanInput,
    ) -> Result<TenantPlanStatus, Error> {
        if tenant == DEFAULT_TENANT {
            return Err(platform_tenant());
        }
        let mut problems = Vec::new();
        self.check_levels(&input.limits, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let plan = self.get_plan(input.plan.trim()).await?;
        let now = Timestamp::now();
        let key = TenantKey::new(tenant);
        let plane = self.plane();
        let db = plane.tenant(tenant);
        let tx = db.begin_write().await?;
        // Cùng khoá toàn cục với tạo / sửa / xoá gói: `lock_key` của handle khách gắn tiền tố khách, hai bên sẽ không
        // chờ nhau trên Postgres (gán vào gói đang bị xoá).
        crate::rows::lock_key(&tx.transaction, LOCK).await?;
        // Khách còn nhận gói: đọc lại trong transaction (bản đọc lúc tìm khách có thể trễ). Khách đã xoá, đã gộp hay
        // dựng dở bị bỏ (chỉ còn chờ xoá hẳn) không nhận gói: dòng gán gói của nó giữ gói "còn khách dùng".
        let found = tx.find::<TenantRow>().filter(TenantRow::ID.eq(tenant.as_uuid())).one().await?;
        let status = still_live(found.as_ref(), tenant)?;
        // Khoá dòng khách tới hết transaction bằng một UPDATE giữ nguyên giá trị, lọc đúng trạng thái vừa đọc: lượt gộp,
        // xoá hẳn hay bỏ dở (không lấy khoá `kernel.plans`) commit chen giữa thì UPDATE không khớp dòng nào (Postgres
        // kiểm lại điều kiện trên bản mới nhất) → từ chối; đến sau thì chờ lần gán này commit. SQLite: transaction ghi
        // đã giữ cả database.
        let held = tx
            .update::<TenantRow>()
            .set(TenantRow::STATUS, status.clone())
            .filter(TenantRow::ID.eq(tenant.as_uuid()))
            .filter(TenantRow::STATUS.eq(status))
            .exec()
            .await?;
        if held == 0 {
            let now =
                tx.find::<TenantRow>().filter(TenantRow::ID.eq(tenant.as_uuid())).one().await?;
            still_live(now.as_ref(), tenant)?;
            return Err(crate::version::changed());
        }
        // Gói còn đó (lần xoá gói giữ cùng khoá): không bao giờ gán vào gói vừa bị xoá.
        if !tx.find::<PlanRow>().filter(PlanRow::ID.eq(plan.id)).exists().await? {
            return Err(plan_not_found(&input.plan));
        }
        let before =
            tx.find::<TenantPlanRow>().filter(TenantPlanRow::TENANT_ID.eq(key)).one().await?;
        let limits = encode(&input.limits)?;
        match &before {
            Some(row) => {
                tx.update::<TenantPlanRow>()
                    .set(TenantPlanRow::PLAN_ID, plan.id)
                    .set(TenantPlanRow::LIMITS, limits.clone())
                    .set(TenantPlanRow::UPDATED_AT, now)
                    .filter(TenantPlanRow::ID.eq(row.id))
                    .exec()
                    .await?;
            }
            None => {
                tx.insert(TenantPlanRow {
                    id: Uuid::now_v7(),
                    tenant_id: key,
                    plan_id: plan.id,
                    limits: limits.clone(),
                    created_at: now,
                    updated_at: now,
                })
                .exec()
                .await?;
            }
        }
        let event = TenantPlanChanged {
            tenant_id: tenant.as_uuid(),
            before: self.described(before.as_ref()).await?,
            after: Some(Assignment { plan: summary(&plan), limits: input.limits }),
        };
        self.record(&tx.transaction, actor, tenant_subject(tenant), &event).await?;
        tx.commit().await?;
        self.forget_with_sandboxes(tenant).await;
        tracing::info!(tenant_id = %tenant, plan = %plan.code, "tenant put on a plan");
        // Đối soát ngay: khách vốn không giới hạn chưa có sổ. Lỗi chỉ ghi log, job định kỳ làm lại.
        if let Err(error) = self.reconcile_tenant(tenant).await {
            tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "usage not reconciled after a plan change; the upkeep job retries");
        }
        self.status(tenant).await
    }

    /// Takes `tenant` off its plan (it gets the default plan, or no limits); no plan assigned: nothing happens.
    /// `expected`: the version of the assignment read (`If-Match`).
    pub(crate) async fn unassign(
        &self,
        actor: Actor,
        tenant: TenantId,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let key = TenantKey::new(tenant);
        let plane = self.plane();
        let db = plane.tenant(tenant);
        let tx = db.begin_write().await?;
        crate::rows::lock_key(&tx.transaction, LOCK).await?;
        let before =
            tx.find::<TenantPlanRow>().filter(TenantPlanRow::TENANT_ID.eq(key)).one().await?;
        // Người gọi đã thấy một lần gán: lần gán đó đã đổi hay đã bị gỡ thì báo, không gỡ lần gán khác.
        if expected.is_some() && expected != before.as_ref().map(|row| row.updated_at) {
            return Err(crate::version::changed());
        }
        let Some(before) = before else { return Ok(()) };
        tx.delete::<TenantPlanRow>().filter(TenantPlanRow::ID.eq(before.id)).exec().await?;
        let event = TenantPlanChanged {
            tenant_id: tenant.as_uuid(),
            before: self.described(Some(&before)).await?,
            after: None,
        };
        self.record(&tx.transaction, actor, tenant_subject(tenant), &event).await?;
        tx.commit().await?;
        self.forget_with_sandboxes(tenant).await;
        tracing::info!(tenant_id = %tenant, "tenant taken off its plan");
        // Khách rơi về gói mặc định thì sổ phải đúng ngay như lúc gán gói.
        if let Err(error) = self.reconcile_tenant(tenant).await {
            tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "usage not reconciled after a plan change; the upkeep job retries");
        }
        Ok(())
    }

    /// Records `event` under the platform tenant, in `transaction` (the control database).
    async fn record<E: Event>(
        &self,
        transaction: &sea_orm::DatabaseTransaction,
        actor: Actor,
        subject: String,
        event: &E,
    ) -> Result<(), Error> {
        let platform = self.registry.default_tenant();
        self.outbox
            .record(&crate::db::Raw::of(transaction), &platform, actor, Some(subject), event)
            .await
    }
}

/// The status of tenant row `row` when it can still be put on a plan; refused when the tenant is gone (deleted or
/// merged: `tenant_not_found`) or set aside to be deleted (`tenant_status_final`).
fn still_live(row: Option<&TenantRow>, tenant: TenantId) -> Result<String, Error> {
    let Some(row) = row else {
        return Err(crate::tenancy::errors::tenant_not_found(&tenant.to_string()));
    };
    match TenantStatus::parse(&row.status) {
        Some(TenantStatus::Deleted | TenantStatus::Merged) => {
            Err(crate::tenancy::errors::tenant_not_found(&tenant.to_string()))
        }
        Some(found) if found.is_final() => {
            Err(crate::tenancy::errors::tenant_status_final(&row.status))
        }
        _ => Ok(row.status.clone()),
    }
}

fn tenant_subject(tenant: TenantId) -> String {
    format!("kernel.tenant:{}", tenant.as_uuid())
}
