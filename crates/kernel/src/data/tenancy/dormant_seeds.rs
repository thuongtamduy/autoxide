//! Initial data of a module for the tenants provisioned while the module was turned off (step 70 P9).
//!
//! A tenant gets every module's initial data when it is provisioned ([`TenantSeed`](super::TenantSeed)), but
//! only from the modules that are turned on in the process that provisions it: a turned-off module never
//! starts, so it has no seeder. The kernel remembers the gap per tenant and fills it once the module is on.
//!
//! - Provisioning a tenant (create, rerun, sandbox, split) first writes one row per module turned off in that
//!   process into `kernel_dormant_seeds` (control plane): `(module, tenant_id)`.
//! - The job `kernel.seed_dormant` (every 10 minutes, control database only, multi-tenant mode) walks the rows
//!   of every module that is turned on with a seeder in the process running it. For each row it takes a short
//!   lease (two workers never seed the same tenant at once), reads the tenant's status again, and seeds only an
//!   `active` tenant, then deletes the row. A tenant still being provisioned, suspended, in maintenance or moving
//!   keeps its row until it is active again (a move or a split never gets a write in the middle of its copy, and
//!   a tenant being erased — always suspended first — is never seeded); a deleted or merged tenant drops its row;
//!   a seeder error keeps the row for the next run. Each tenant is seeded once per row, so data a tenant
//!   removed on purpose afterwards does not come back.
//! - A seeding gets at most `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`, like a request: a move or split that starts
//!   right after the status was read waits that long (plus the tenant cache) before copying, so a seeding never
//!   writes into a copy. A seeding cut by the limit keeps its row; seeders are safe to rerun.
//! - Modules turned on without a seeder drop their rows; rows of modules this process does not know are left
//!   alone (another process may run them).

use std::sync::Arc;

use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use uuid::Uuid;

use super::admin::{NamedSeed, Seeds, TenantRow, plane};
use super::{DatabaseRegistry, TenantId, TenantStatus};
use crate::db::Queries as _;
use crate::error::Error;
use crate::job::{JobContext, JobHandler};
use crate::migration::schema;
use crate::time::{Duration, Timestamp};

/// Job kind that seeds the modules turned on again.
pub(crate) const SEED_DORMANT: &str = "kernel.seed_dormant";

const TABLE: &str = "kernel_dormant_seeds";

/// How long a run owns a row before another worker may take it over.
const LEASE: Duration = Duration::from_mins(15);

/// Rows read per query.
const BATCH: u64 = 200;

pub(crate) mod row {
    //! The `kernel_dormant_seeds` table (control plane).
    use crate::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_dormant_seeds")]
    #[non_exhaustive]
    pub struct Model {
        /// The module turned off when the tenant was provisioned.
        #[sea_orm(primary_key, auto_increment = false)]
        pub module: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub tenant_id: Uuid,
        pub marked_at: Timestamp,
        /// The run that holds the row, until `claimed_until`.
        pub claimed_by: Option<Uuid>,
        pub claimed_until: Option<Timestamp>,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

/// Migration that creates `kernel_dormant_seeds` (control plane).
pub(crate) struct CreateDormantSeeds;

impl crate::migration::Migration for CreateDormantSeeds {
    fn name(&self) -> &'static str {
        "k0008_dormant_seeds"
    }

    fn up(&self, plan: &mut crate::migration::Plan) {
        plan.create_table(
            crate::migration::Table::new(TABLE)
                .column(schema::string_len("module", 64))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("marked_at"))
                .column(schema::uuid_null("claimed_by"))
                .column(schema::timestamp_with_time_zone_null("claimed_until"))
                .primary_key(["module", "tenant_id"]),
        );
    }

    fn down(&self, plan: &mut crate::migration::Plan) {
        plan.drop_table(TABLE);
    }
}

/// Marks every module turned off in this process before `tenant` is seeded: their initial data is missing
/// for that tenant until they are turned on again.
pub(super) async fn mark(
    registry: &DatabaseRegistry,
    dormant: &[&'static str],
    tenant: TenantId,
) -> Result<(), Error> {
    for module in dormant {
        let active = row::ActiveModel {
            module: Set((*module).to_owned()),
            tenant_id: Set(tenant.as_uuid()),
            marked_at: Set(Timestamp::now()),
            claimed_by: Set(None),
            claimed_until: Set(None),
        };
        // Đã có dòng (chạy lại bước tạo khách) thì giữ nguyên.
        row::Entity::insert(active)
            .on_conflict(
                OnConflict::columns([row::Column::Module, row::Column::TenantId])
                    .do_nothing()
                    .to_owned(),
            )
            .exec_without_returning(registry.control().write())
            .await?;
    }
    Ok(())
}

/// What one run did, for logs and tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// (module, tenant) pairs seeded.
    pub seeded: Vec<(&'static str, Uuid)>,
    /// Rows still waiting (tenant not active yet, or its seeder failed).
    pub waiting: usize,
}

/// Seeds the tenants marked for the modules turned on in this process (the job `kernel.seed_dormant`), in
/// registration order. Every row is tried; the first error is returned after the others ran.
pub(crate) async fn run(
    registry: &DatabaseRegistry,
    seeds: &Seeds,
    limit: std::time::Duration,
) -> Result<Outcome, Error> {
    let mut outcome = Outcome::default();
    let mut first_error = None;
    for seed in seeds.all() {
        if let Err(error) = seed_module(registry, seed, limit, &mut outcome).await {
            first_error.get_or_insert(error);
        }
    }
    // Module bật mà không có dữ liệu khởi đầu: không có gì để gieo.
    for module in seeds.enabled() {
        if seeds.seeder(module).is_none() {
            row::Entity::delete_many()
                .filter(row::Column::Module.eq(*module))
                .exec(registry.control().write())
                .await?;
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(outcome),
    }
}

async fn seed_module(
    registry: &DatabaseRegistry,
    (module, seed): &NamedSeed,
    limit: std::time::Duration,
    outcome: &mut Outcome,
) -> Result<(), Error> {
    let run = Uuid::now_v7();
    let mut first_error = None;
    let mut after: Option<Uuid> = None;
    loop {
        let mut query = row::Entity::find()
            .filter(row::Column::Module.eq(*module))
            .order_by_asc(row::Column::TenantId)
            .limit(BATCH);
        if let Some(after) = after {
            query = query.filter(row::Column::TenantId.gt(after));
        }
        let rows = query.all(registry.control().read()).await?;
        let Some(last) = rows.last() else { break };
        after = Some(last.tenant_id);
        let full = rows.len() as u64 == BATCH;
        for found in rows {
            let tenant = found.tenant_id;
            match seed_one(registry, module, seed.as_ref(), tenant, run, limit).await {
                Ok(Step::Seeded) => outcome.seeded.push((*module, tenant)),
                Ok(Step::Waiting) => outcome.waiting += 1,
                Ok(Step::Dropped | Step::Busy) => {}
                Err(error) => {
                    tracing::warn!(module, tenant_id = %tenant, error = %error, "seeding a tenant for a module turned on again failed; retried later");
                    outcome.waiting += 1;
                    release(registry, module, tenant, run).await?;
                    first_error.get_or_insert(error);
                }
            }
        }
        if !full {
            break;
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// What happened to one row.
enum Step {
    Seeded,
    /// The tenant is not active yet: the row stays.
    Waiting,
    /// The tenant is gone (deleted, merged): the row was deleted.
    Dropped,
    /// Another run holds the row.
    Busy,
}

fn key(module: &str, tenant: Uuid) -> Condition {
    Condition::all().add(row::Column::Module.eq(module)).add(row::Column::TenantId.eq(tenant))
}

async fn seed_one(
    registry: &DatabaseRegistry,
    module: &str,
    seed: &dyn super::TenantSeed,
    tenant: Uuid,
    run: Uuid,
    limit: std::time::Duration,
) -> Result<Step, Error> {
    let now = Timestamp::now();
    let free = Condition::any()
        .add(row::Column::ClaimedUntil.is_null())
        .add(row::Column::ClaimedUntil.lt(now));
    let claimed = row::Entity::update_many()
        .col_expr(row::Column::ClaimedBy, Expr::value(run))
        .col_expr(row::Column::ClaimedUntil, Expr::value(now + LEASE))
        .filter(key(module, tenant))
        .filter(free)
        .exec(registry.control().write())
        .await?;
    if claimed.rows_affected != 1 {
        return Ok(Step::Busy);
    }
    let mine = || key(module, tenant).add(row::Column::ClaimedBy.eq(run));
    // Trạng thái đọc lại ngay trước khi gieo, từ kết nối ghi (không replica, không cache của registry).
    let status = plane(registry.control())
        .read_latest()
        .find::<TenantRow>()
        .filter(TenantRow::ID.eq(tenant))
        .one()
        .await?
        .map(|row| TenantStatus::parse(&row.status));
    match status {
        None | Some(Some(TenantStatus::Deleted | TenantStatus::Merged)) => {
            row::Entity::delete_many().filter(mine()).exec(registry.control().write()).await?;
            Ok(Step::Dropped)
        }
        Some(Some(TenantStatus::Active)) => {
            let id = TenantId::from_uuid(tenant);
            registry.invalidate(id);
            let context = registry.tenant(id).await?;
            // Không quá thời hạn của một request: lệnh dời / tách khách bắt đầu ngay sau lần đọc trạng thái ở trên
            // chờ đúng chừng đó (cộng TTL cache) trước khi chép, nên lượt gieo không bao giờ ghi vào giữa bản chép.
            // Quá hạn thì bỏ dở (transaction chưa commit bị huỷ), giữ dòng cho lượt sau — bộ gieo chạy lại được.
            tokio::time::timeout(limit, seed.seed(&context)).await.map_err(|_| {
                Error::internal(format!(
                    "seeding module `{module}` for tenant {tenant} took longer than {} seconds",
                    limit.as_secs_f64()
                ))
            })??;
            row::Entity::delete_many().filter(mine()).exec(registry.control().write()).await?;
            Ok(Step::Seeded)
        }
        // Đang tạo, tạm khoá (có thể sắp bị xoá), bảo trì, đang dời hay trạng thái lạ: chờ lượt sau.
        Some(_) => {
            release(registry, module, tenant, run).await?;
            Ok(Step::Waiting)
        }
    }
}

/// Gives the lease of a row back (the row stays).
async fn release(
    registry: &DatabaseRegistry,
    module: &str,
    tenant: Uuid,
    run: Uuid,
) -> Result<(), Error> {
    row::Entity::update_many()
        .col_expr(row::Column::ClaimedBy, Expr::value(Option::<Uuid>::None))
        .col_expr(row::Column::ClaimedUntil, Expr::value(Option::<Timestamp>::None))
        .filter(key(module, tenant))
        .filter(row::Column::ClaimedBy.eq(run))
        .exec(registry.control().write())
        .await?;
    Ok(())
}

/// Runner of the job `kernel.seed_dormant` (a job of the whole control database).
pub(crate) struct SeedDormant {
    pub(crate) registry: DatabaseRegistry,
    pub(crate) seeds: Seeds,
    /// Longest time for one seeding (`AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`).
    pub(crate) limit: std::time::Duration,
}

#[async_trait::async_trait]
impl JobHandler for SeedDormant {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        let outcome = run(&self.registry, &self.seeds, self.limit).await?;
        if !outcome.seeded.is_empty() || outcome.waiting > 0 {
            tracing::info!(
                seeded = outcome.seeded.len(),
                waiting = outcome.waiting,
                "initial data of modules turned on again"
            );
        }
        Ok(())
    }
}

/// Schedule of the job `kernel.seed_dormant`: every 10 minutes, only on the control database.
pub(crate) fn schedule() -> crate::job::Schedule {
    crate::job::Schedule::new(SEED_DORMANT, SEED_DORMANT, std::time::Duration::from_secs(600))
        .on_control_only()
}

/// The runner, shared.
pub(crate) fn runner(
    registry: DatabaseRegistry,
    seeds: Seeds,
    limit: std::time::Duration,
) -> Arc<SeedDormant> {
    Arc::new(SeedDormant { registry, seeds, limit })
}

#[cfg(test)]
mod tests;
