//! Initial data of a module for the tenants provisioned while the module was turned off (step 70 P9).
//!
//! A tenant gets every module's initial data when it is provisioned ([`TenantSeed`](super::TenantSeed)), but
//! only from the modules that are turned on in the process that provisions it: a turned-off module never
//! starts, so it has no seeder. The kernel remembers the gap per tenant and fills it once the module is on.
//!
//! - Provisioning a tenant (create, rerun, sandbox, split) first writes one row per module turned off in that
//!   process into `kernel_dormant_seeds` (control plane): `(module, tenant_id)`.
//! - The job `kernel.seed_dormant` (every 10 minutes, control database only, multi-tenant mode) walks the rows
//!   of every module that is turned on with a seeder in the process running it. It reads the tenant's status
//!   again and, for an `active` tenant, puts the job `kernel.seed_dormant_tenant` (unique per tenant and
//!   module) on the job queue of the tenant's own database. A tenant still being provisioned, suspended, in
//!   maintenance or moving keeps its row until it is active again; a deleted or merged tenant drops its row.
//! - The tenant job seeds the module and deletes the row. Because it is an ordinary job of the tenant, a move or
//!   split waits for the jobs held at the source (and copies the ones not run yet) and workers take no job of a
//!   `moving` tenant: a seeding never writes into a copy, so there is no gap between reading `active` and the
//!   end of the seeding (the job rereads the status before writing, and a stale worker cache is the same weakness
//!   every job of a tenant has). A job that finds the tenant no longer `active`, or the row gone, ends without writing;
//!   a seeder error runs it again with backoff. Each tenant is seeded once per row, so data a tenant removed on
//!   purpose afterwards does not come back; seeders are safe to rerun.
//! - Modules turned on without a seeder drop their rows; rows of modules this process does not know are left
//!   alone (another process may run them).

use std::sync::Arc;

use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use uuid::Uuid;

use super::admin::{Seeds, TenantRow, plane};
use super::{DatabaseRegistry, TenantId, TenantStatus};
use crate::db::Queries as _;
use crate::error::Error;
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use crate::migration::schema;
use crate::time::Timestamp;

/// Job kind of the sweep (control database) that hands marked tenants to their own queue.
pub(crate) const SEED_DORMANT: &str = "kernel.seed_dormant";

/// Job kind that seeds one module for one tenant (a job of the tenant's own database).
pub(crate) const SEED_TENANT: &str = "kernel.seed_dormant_tenant";

const TABLE: &str = "kernel_dormant_seeds";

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

/// What one sweep did, for logs and tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// (module, tenant) pairs put on the tenant's job queue.
    pub queued: Vec<(&'static str, Uuid)>,
    /// Rows still waiting (tenant not active yet).
    pub waiting: usize,
}

/// The job of one tenant that seeds one module (`kernel.seed_dormant_tenant`).
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SeedTenant {
    module: String,
}

impl Job for SeedTenant {
    const KIND: &'static str = SEED_TENANT;
}

/// One sweep (the job `kernel.seed_dormant`): for the modules turned on with a seeder in this process, hands
/// every marked tenant that is `active` to the job queue of the tenant's own database. Every row is tried; the
/// first error is returned after the others ran.
pub(crate) async fn run(
    registry: &DatabaseRegistry,
    seeds: &Seeds,
    jobs: &JobQueue,
) -> Result<Outcome, Error> {
    let mut outcome = Outcome::default();
    let mut first_error = None;
    for seed in seeds.all() {
        if let Err(error) = sweep_module(registry, seed.0, jobs, &mut outcome).await {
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

async fn sweep_module(
    registry: &DatabaseRegistry,
    module: &'static str,
    jobs: &JobQueue,
    outcome: &mut Outcome,
) -> Result<(), Error> {
    let mut first_error = None;
    let mut after: Option<Uuid> = None;
    loop {
        let mut query = row::Entity::find()
            .filter(row::Column::Module.eq(module))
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
            match hand_over(registry, module, tenant, jobs).await {
                Ok(Step::Queued) => outcome.queued.push((module, tenant)),
                Ok(Step::Waiting) => outcome.waiting += 1,
                Ok(Step::Dropped) => {}
                Err(error) => {
                    tracing::warn!(module, tenant_id = %tenant, error = %error, "queueing the seeding of a tenant for a module turned on again failed; retried later");
                    outcome.waiting += 1;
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
    Queued,
    /// The tenant is not active yet, or its job is already queued: the row stays.
    Waiting,
    /// The tenant is gone (deleted, merged): the row was deleted.
    Dropped,
}

fn key(module: &str, tenant: Uuid) -> Condition {
    Condition::all().add(row::Column::Module.eq(module)).add(row::Column::TenantId.eq(tenant))
}

/// The unique key of the seeding job: one per (tenant, module, hour). The queue keeps finished jobs for days and
/// dead-lettered ones for good, and a key that matches any of them adds no job; the hour in the key lets a later
/// sweep queue a new job after a job that ended without seeding, while sweeps within the hour never stack jobs.
fn unique_key(module: &str) -> String {
    format!("{SEED_TENANT}:{module}:{}", Timestamp::now().as_unix_seconds() / 3600)
}

async fn hand_over(
    registry: &DatabaseRegistry,
    module: &'static str,
    tenant: Uuid,
    jobs: &JobQueue,
) -> Result<Step, Error> {
    // Trạng thái đọc từ kết nối ghi (không replica, không cache của registry).
    let status = plane(registry.control())
        .read_latest()
        .find::<TenantRow>()
        .filter(TenantRow::ID.eq(tenant))
        .one()
        .await?
        .map(|row| TenantStatus::parse(&row.status));
    match status {
        None | Some(Some(TenantStatus::Deleted | TenantStatus::Merged)) => {
            row::Entity::delete_many()
                .filter(key(module, tenant))
                .exec(registry.control().write())
                .await?;
            Ok(Step::Dropped)
        }
        Some(Some(TenantStatus::Active)) => {
            let id = TenantId::from_uuid(tenant);
            registry.invalidate(id);
            let context = registry.tenant(id).await?;
            // Job nằm trong hàng đợi của chính database của khách: dời / tách khách chờ job đang chạy nhả (và
            // chép luôn job chưa chạy), worker không nhận job của khách đang dời — nên bước gieo không còn khe
            // giữa lúc đọc trạng thái và lúc ghi.
            let transaction = context.database().begin_write().await?;
            let queued = jobs
                .enqueue(
                    &crate::db::Raw::of(&transaction),
                    &context,
                    &SeedTenant { module: module.to_owned() },
                    EnqueueOptions::default().unique_key(unique_key(module)),
                )
                .await?;
            transaction.commit().await?;
            // Đã có job cùng khoá trong giờ này (lượt quét khác xếp rồi): không đếm là vừa xếp.
            Ok(if queued.is_some() { Step::Queued } else { Step::Waiting })
        }
        // Đang tạo, tạm khoá (có thể sắp bị xoá), bảo trì, đang dời hay trạng thái lạ: chờ lượt sau.
        Some(_) => Ok(Step::Waiting),
    }
}

/// Runner of the job `kernel.seed_dormant` (a job of the whole control database): the sweep.
pub(crate) struct SeedDormant {
    pub(crate) registry: DatabaseRegistry,
    pub(crate) seeds: Seeds,
    pub(crate) jobs: JobQueue,
}

#[async_trait::async_trait]
impl JobHandler for SeedDormant {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        let outcome = run(&self.registry, &self.seeds, &self.jobs).await?;
        if !outcome.queued.is_empty() || outcome.waiting > 0 {
            tracing::info!(
                queued = outcome.queued.len(),
                waiting = outcome.waiting,
                "initial data of modules turned on again"
            );
        }
        Ok(())
    }
}

/// Runner of the job `kernel.seed_dormant_tenant`: seeds one module for the job's tenant, then deletes the mark.
/// Safe to rerun: a tenant that is not `active` any more, a mark that is gone, or a process without a seeder for
/// the module ends the job without writing (the mark stays, and the sweep of a later hour queues a new job); a
/// seeder error runs the job again later (backoff), and a job that fails for good is replaced the same way.
pub(crate) struct SeedTenantRunner {
    pub(crate) registry: DatabaseRegistry,
    pub(crate) seeds: Seeds,
}

#[async_trait::async_trait]
impl JobHandler for SeedTenantRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: SeedTenant = serde_json::from_value(job.payload.clone())
            .map_err(|error| Error::internal(format!("seed job payload: {error}")))?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("the seed job of a tenant has no tenant"))?;
        let module = payload.module.as_str();
        // Trạng thái đọc lại từ kết nối ghi, không qua cache của registry (như lượt quét): khách vừa bị dời / tạm
        // khoá thì không ghi. Job kết thúc `Ok` mà chưa gieo thì dòng ở lại và lượt quét của giờ sau xếp job mới.
        let status = plane(self.registry.control())
            .read_latest()
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(tenant.id().as_uuid()))
            .one()
            .await?
            .map(|row| TenantStatus::parse(&row.status));
        if status != Some(Some(TenantStatus::Active)) {
            return Ok(());
        }
        let Some((_, seed)) = self.seeds.seeder(module) else { return Ok(()) };
        let marked = row::Entity::find()
            .filter(key(module, tenant.id().as_uuid()))
            .one(self.registry.control().write())
            .await?;
        if marked.is_none() {
            return Ok(());
        }
        seed.seed(tenant).await?;
        row::Entity::delete_many()
            .filter(key(module, tenant.id().as_uuid()))
            .exec(self.registry.control().write())
            .await?;
        Ok(())
    }
}

/// Schedule of the job `kernel.seed_dormant`: every 10 minutes, only on the control database.
pub(crate) fn schedule() -> crate::job::Schedule {
    crate::job::Schedule::new(SEED_DORMANT, SEED_DORMANT, std::time::Duration::from_secs(600))
        .on_control_only()
}

/// The runners of both jobs.
pub(crate) fn registrations(
    registry: &DatabaseRegistry,
    seeds: &Seeds,
    jobs: &JobQueue,
) -> [crate::job::JobRegistration; 2] {
    [
        crate::job::JobRegistration::new(
            SEED_DORMANT,
            Arc::new(SeedDormant {
                registry: registry.clone(),
                seeds: seeds.clone(),
                jobs: jobs.clone(),
            }),
        ),
        crate::job::JobRegistration::new(
            SEED_TENANT,
            Arc::new(SeedTenantRunner { registry: registry.clone(), seeds: seeds.clone() }),
        ),
    ]
}

#[cfg(test)]
mod tests;
