//! A schedule for each tenant (`Schedule::for_each_tenant`): how one turn becomes one job per tenant.
//!
//! The worker puts ONE job of the whole database on the queue when a turn starts (`worker/upkeep.rs`), of the
//! schedule's own kind, whose payload names a page of the tenant register instead of the schedule's payload
//! ([`Page`]). `run_job` tells such a job by its payload ([`runner_key`]) and never hands it to a module: [`EachTenant`]
//! queues the next page, then puts one job on the queue of each tenant of its page, in short transactions.
//!
//! - **One job per tenant and turn**: the unique key `schedule:<name>:<turn>` in the tenant's own rows. Running a page
//!   again (a crash, two workers, a retry) adds nothing.
//! - **Nobody is missed**: the pages walk the register of tenants once. A tenant that cannot take the job now (being
//!   provisioned) makes the page put itself off and look again, until the turn ends.
//! - **The latest turn only**: a page that runs after the next turn started does nothing, and neither does a tenant's job
//!   that runs for the first time then ([`is_over`]).

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::defer::Deferred;
use super::schedule::{Slot, slot_key};
use super::worker::Gate;
use super::{
    ClaimedJob, EnqueueOptions, JobContext, JobHandler, JobQueue, Schedule, module_of, table_name,
};
use crate::db::Queries as _;
use crate::error::Error;
use crate::tenancy::admin::{TenantRow, plane};
use crate::tenancy::{DatabaseRegistry, NO_TENANT, TenancyMode, TenantId, TenantStatus};
use crate::time::Timestamp;

/// Tenants per page: one job, and at most this many inserts in one transaction.
const PAGE: u64 = 200;

/// A page with tenants that cannot take the job yet looks again after this long.
const LOOK_AGAIN: SignedDuration = SignedDuration::from_mins(5);

/// A page of a schedule this server does not know (another version runs beside it) goes back for another server to take
/// after this long.
const OTHER_SERVER: SignedDuration = SignedDuration::from_mins(1);

/// Tenants written in one transaction: other writers get their turn in between, and what was written stays when a later
/// one fails.
const PER_TRANSACTION: usize = 25;
/// The only field of a page's payload, and the key of [`EachTenant`] among the worker's runners: no job kind has this
/// form.
pub(crate) const EACH_TENANT: &str = "$each_tenant";

/// What the runner of `job` is registered under: its kind, or [`EACH_TENANT`] for a page.
pub(super) fn runner_key(job: &ClaimedJob) -> &str {
    // Payload do `Page::to_payload` ghi: object một trường, nên luôn mở đầu như vậy (không phải đọc JSON của mọi job).
    let page = job.tenant == NO_TENANT
        && job.payload.strip_prefix("{\"").is_some_and(|rest| rest.starts_with(EACH_TENANT));
    if page { EACH_TENANT } else { &job.kind }
}

/// Whether claimed job `job` is a tenant's job of an earlier turn that has never run (the servers were down, or the plan
/// held it back): the job of the turn under way does its work, so that a tenant makes up for missed turns once. One that
/// has run goes on — a retry, or an operator's from the dead-letter queue — so a failing job is not lost.
pub(super) fn is_over(schedules: &[Schedule], job: &ClaimedJob, now: Timestamp) -> bool {
    // `last_error`: người vận hành chạy lại job hỏng thì số lần thử về 0, nhưng lỗi cũ còn đó.
    if job.tenant == NO_TENANT || job.attempts > 1 || job.last_error.is_some() {
        return false;
    }
    let Some(key) = job.unique_key.as_deref() else { return false };
    schedules
        .iter()
        .filter(|schedule| schedule.is_for_each_tenant() && schedule.kind == job.kind)
        .any(|schedule| {
            key.strip_prefix(&slot_key(schedule.name, ""))
                .is_some_and(|turn| schedule.is_earlier(turn, now))
        })
}

/// One page of a turn: the tenants after `after`, by id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Page {
    schedule: String,
    /// The turn ([`Slot::key`]).
    turn: String,
    /// When the turn started and when the next one does, in Unix seconds.
    at: i64,
    until: i64,
    after: Option<Uuid>,
}

impl Page {
    fn to_payload(&self) -> Result<Value, Error> {
        let page = serde_json::to_value(self).map_err(Error::internal)?;
        Ok(Value::Object([(EACH_TENANT.to_owned(), page)].into_iter().collect()))
    }

    fn of(job: &JobContext) -> Result<Page, Error> {
        let page = job.payload.get(EACH_TENANT).cloned().unwrap_or_default();
        serde_json::from_value(page).map_err(|error| {
            Error::internal(format!("a page of a schedule cannot be read: {error}"))
        })
    }
}

/// The payload of the first page of turn `slot` of `schedule`.
pub(super) fn first_page(schedule: &Schedule, slot: &Slot) -> Result<Value, Error> {
    Page {
        schedule: schedule.name.to_owned(),
        turn: slot.key.clone(),
        at: slot.at.as_unix_seconds(),
        until: slot.until.as_unix_seconds(),
        after: None,
    }
    .to_payload()
}

/// The worker's runner of the pages, of every module.
pub(crate) struct EachTenant {
    /// The schedules for each tenant.
    pub(crate) schedules: Vec<Schedule>,
    pub(crate) registry: DatabaseRegistry,
    pub(crate) gate: Gate,
}

#[async_trait::async_trait]
impl JobHandler for EachTenant {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.queue_page(&Page::of(job)?, job).await
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        // Chỉ báo người vận hành: chạy lại được bằng `autoxide jobs retry` tới khi lượt hết.
        tracing::error!(
            job_id = %job.id,
            kind = %job.kind,
            error,
            "a page of tenants did not get their scheduled jobs of this turn"
        );
    }
}

/// A tenant of a page, as the register had it when it was read.
struct Listed {
    id: TenantId,
    status: Option<TenantStatus>,
}

impl EachTenant {
    async fn queue_page(&self, page: &Page, job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        let ends = Timestamp::from_unix_seconds(page.until).unwrap_or(Timestamp::MAX);
        let started = Timestamp::from_unix_seconds(page.at).unwrap_or(now);
        if now >= ends {
            tracing::info!(
                schedule = %page.schedule,
                turn = %page.turn,
                "the next turn has started; the rest of this one is dropped"
            );
            return Ok(());
        }
        // Máy chủ bản khác (đang nâng dần) xếp trang của lịch mà bản này chưa có: trả lại cho máy biết lịch đó. Lịch đã gỡ
        // hẳn thì trang tự bỏ khi lượt hết.
        let known = self.schedules.iter().find(|known| known.name == page.schedule);
        let Some((schedule, module)) = known.and_then(|one| Some((one, module_of(one.kind)?)))
        else {
            return Err(Deferred::until(std::cmp::min(now + OTHER_SERVER, ends)).into());
        };
        let tenants = self.tenants_after(page.after, started).await?;
        // Trang sau vào hàng đợi TRƯỚC: khách chưa nhận được ở trang này không giữ các trang sau lại.
        if tenants.len() as u64 >= PAGE
            && let Some(last) = tenants.last()
        {
            let next = Page { after: Some(last.id.as_uuid()), ..page.clone() };
            let key = format!("{}:{}", slot_key(&page.schedule, &page.turn), last.id);
            let options = EnqueueOptions::default().run_at(started).unique_key(key);
            JobQueue::new(module)
                .enqueue_value(
                    self.registry.control().write(),
                    NO_TENANT,
                    schedule.kind,
                    next.to_payload()?,
                    options,
                )
                .await?;
        }
        let mut waiting = 0;
        let mut ready = Vec::new();
        for tenant in tenants {
            match tenant.status {
                Some(TenantStatus::Active) => {}
                Some(TenantStatus::Provisioning) => {
                    waiting += 1;
                    continue;
                }
                // Tạm khoá, đã xoá, bị bỏ dở (hay trạng thái lạ): bỏ qua lượt này.
                _ => continue,
            }
            match self.gate.blocks(module, schedule.kind, tenant.id).await {
                Ok(false) => ready.push(tenant.id),
                Ok(true) => {}
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant.id, error = %error, "a tenant's plan cannot be read; its scheduled job waits");
                    waiting += 1;
                }
            }
        }
        for some in ready.chunks(PER_TRANSACTION) {
            waiting += some.len() - self.queue_for(some, (schedule, module), page).await?;
        }
        if waiting == 0 {
            return Ok(());
        }
        tracing::debug!(schedule = %page.schedule, job_id = %job.id, waiting, "tenants cannot take their scheduled job yet");
        Err(Deferred::until(std::cmp::min(now + LOOK_AGAIN, ends)).into())
    }

    /// Up to [`PAGE`] tenants after `after`, by id, that existed when the turn started, whatever their status: a page run
    /// again must cover the same tenants, or one that was waiting could fall between two pages.
    async fn tenants_after(
        &self,
        after: Option<Uuid>,
        started: Timestamp,
    ) -> Result<Vec<Listed>, Error> {
        if self.registry.mode() == TenancyMode::Single {
            let tenant = self.registry.default_tenant();
            return Ok(vec![Listed { id: tenant.id(), status: Some(tenant.status()) }]);
        }
        // `read_latest`: trạng thái dẫn tới một lần ghi, không đọc bản sao trễ.
        let plane = plane(self.registry.control());
        let read = plane.read_latest();
        let mut find = read.find::<TenantRow>().filter(TenantRow::CREATED_AT.lte(started));
        if let Some(after) = after {
            find = find.filter(TenantRow::ID.gt(after));
        }
        let rows = find.order_asc(TenantRow::ID).limit(PAGE).all().await?;
        Ok(rows
            .into_iter()
            .map(|row| Listed {
                id: TenantId::from_uuid(row.id),
                status: TenantStatus::parse(&row.status),
            })
            .collect())
    }

    /// Of `ids`, those still `active`, read just before writing.
    async fn still_active(&self, ids: &[TenantId]) -> Result<Vec<TenantId>, Error> {
        if self.registry.mode() == TenancyMode::Single {
            return Ok(ids.to_vec());
        }
        let plane = plane(self.registry.control());
        let read = plane.read_latest();
        let rows = read
            .find::<TenantRow>()
            .filter(TenantRow::ID.is_in(ids.iter().map(TenantId::as_uuid)))
            .filter(TenantRow::STATUS.eq(TenantStatus::Active.as_str().to_owned()))
            .order_asc(TenantRow::ID)
            .all()
            .await?;
        Ok(rows.into_iter().map(|row| TenantId::from_uuid(row.id)).collect())
    }

    /// Puts the job of the turn on the queue of each of `ids` that is still active; returns how many of them need no other
    /// look.
    async fn queue_for(
        &self,
        ids: &[TenantId],
        (schedule, module): (&Schedule, &'static str),
        page: &Page,
    ) -> Result<usize, Error> {
        let database = self.registry.control();
        // Module tắt chưa từng chạy ở đây: không có bảng, không có gì để dọn.
        if self.gate.dormant.contains(module)
            && !crate::migration::has_table(database.write(), &table_name(module)).await?
        {
            return Ok(ids.len());
        }
        // Đọc lại trạng thái SAU khi có kết nối và ngay trước khi ghi: chờ kết nối có thể lâu, khách có thể vừa bị tạm khoá hay xoá.
        let there = self.still_active(ids).await?;
        if there.is_empty() {
            return Ok(0);
        }
        let queue = JobQueue::new(module);
        let now = Timestamp::now();
        let started = Timestamp::from_unix_seconds(page.at).unwrap_or(now);
        let transaction = database.begin_write().await?;
        let key = slot_key(&page.schedule, &page.turn);
        for tenant in &there {
            let options = EnqueueOptions::default()
                .run_at(run_at(*tenant, schedule, started, now))
                .unique_key(key.clone());
            queue
                .enqueue_value(
                    &transaction,
                    *tenant,
                    schedule.kind,
                    schedule.payload.clone(),
                    options,
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(there.len())
    }
}

/// When the job of `tenant` runs: at its place in the window of the schedule after the turn `started`; a place that
/// has passed (the servers were down) counts from `now`, so that making up for a turn is spread too.
fn run_at(tenant: TenantId, schedule: &Schedule, started: Timestamp, now: Timestamp) -> Timestamp {
    let window = u64::try_from(schedule.spread().as_millis()).unwrap_or(u64::MAX);
    if window == 0 {
        return started;
    }
    // Nửa sau của UUIDv7 là ngẫu nhiên: chia đều các khách, và một khách luôn ở cùng chỗ trong khoảng.
    let (_, random) = tenant.as_uuid().as_u64_pair();
    let place = SignedDuration::from_millis(i64::try_from(random % window).unwrap_or(0));
    if started + place >= now { started + place } else { now + place }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn tenant(random: u64) -> TenantId {
        TenantId::from_uuid(Uuid::from_u64_pair(0x0199_0000_0000_7000, random))
    }

    #[test]
    fn rai_deu_trong_khoang_va_giu_cho() {
        let schedule = Schedule::daily("demo.daily", "demo.work", "00:00", "UTC").for_each_tenant();
        let started: Timestamp = "2026-12-24T00:00:00Z".parse().unwrap();
        assert_eq!(run_at(tenant(7), &schedule, started, started), started);
        let schedule = schedule.spread_over(Duration::from_secs(10));
        let place = SignedDuration::from_millis(2_345);
        let one = tenant(42_345);
        assert_eq!(run_at(one, &schedule, started, started), started + place);
        // Máy chủ nghỉ quá chỗ của khách: tính từ lúc này, không dồn mọi khách vào một lúc.
        let late = started + SignedDuration::from_hours(3);
        assert_eq!(run_at(one, &schedule, started, late), late + place);
    }

    #[test]
    fn job_chia_khong_toi_module() {
        let page = Page {
            schedule: "demo.daily".to_owned(),
            turn: "2026-12-24".to_owned(),
            at: 0,
            until: 1,
            after: Some(Uuid::now_v7()),
        };
        let job = |tenant: TenantId, payload: &str| ClaimedJob {
            tenant,
            id: Uuid::now_v7(),
            kind: "demo.work".to_owned(),
            payload: payload.to_owned(),
            attempts: 1,
            max_attempts: 10,
            unique_key: None,
            last_error: None,
            traceparent: None,
        };
        let payload = page.to_payload().unwrap().to_string();
        assert_eq!(runner_key(&job(NO_TENANT, &payload)), EACH_TENANT);
        // Trang bản khác ghi, không đọc được: vẫn không phải việc của module.
        assert_eq!(runner_key(&job(NO_TENANT, r#"{"$each_tenant":7}"#)), EACH_TENANT);
        assert_eq!(runner_key(&job(tenant(1), &payload)), "demo.work");
        assert_eq!(runner_key(&job(NO_TENANT, "null")), "demo.work");
        assert_eq!(runner_key(&job(NO_TENANT, r#"{"after":null}"#)), "demo.work");
    }

    #[test]
    fn job_cua_luot_da_het_ma_chua_chay_thi_bo() {
        let daily = Schedule::daily("demo.daily", "demo.work", "00:00", "UTC");
        let schedules = [daily.clone().for_each_tenant()];
        let now: Timestamp = "2026-12-24T08:00:00Z".parse().unwrap();
        let job = |tenant: TenantId, kind: &str, key: Option<&str>, attempts: i32| ClaimedJob {
            tenant,
            id: Uuid::now_v7(),
            kind: kind.to_owned(),
            payload: "null".to_owned(),
            attempts,
            max_attempts: 10,
            unique_key: key.map(str::to_owned),
            last_error: None,
            traceparent: None,
        };
        let old = Some("schedule:demo.daily:2026-12-23");
        let over = |job: ClaimedJob| is_over(&schedules, &job, now);
        assert!(over(job(tenant(1), "demo.work", old, 1)));
        // Đang thử lại, lượt hiện tại, job module tự xếp, job loại khác, job của cả database: chạy như thường.
        assert!(!over(job(tenant(1), "demo.work", old, 2)));
        let retried = ClaimedJob {
            last_error: Some("failed".to_owned()),
            ..job(tenant(1), "demo.work", old, 1)
        };
        assert!(!over(retried), "an operator retried it");
        // Giờ của lịch vừa dời muộn hơn: job của ngày mai theo cách tính mới vẫn phải chạy.
        assert!(!over(job(tenant(1), "demo.work", Some("schedule:demo.daily:2026-12-25"), 1)));
        // Lịch từng là "mỗi N giây": khoá dạng khác, không so được.
        assert!(!over(job(tenant(1), "demo.work", Some("schedule:demo.daily:12"), 1)));
        assert!(!over(job(tenant(1), "demo.work", Some("schedule:demo.daily:2026-12-24"), 1)));
        assert!(!over(job(tenant(1), "demo.work", Some("mine"), 1)));
        assert!(!over(job(tenant(1), "demo.work", None, 1)));
        assert!(!over(job(tenant(1), "demo.other", old, 1)));
        assert!(!over(job(NO_TENANT, "demo.work", old, 1)));
        assert!(!is_over(&[daily], &job(tenant(1), "demo.work", old, 1), now));
    }
}
