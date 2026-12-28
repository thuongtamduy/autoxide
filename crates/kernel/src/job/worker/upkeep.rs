// Việc định kỳ của worker trong mỗi lượt: xếp job theo lịch, dọn job xong lâu, đưa job kẹt vào dead-letter. Tách
// khỏi `worker.rs` theo trách nhiệm. Là module con của `worker` nên đọc được trường riêng của `Worker`.

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::time::{Duration, Instant};

use super::super::each_tenant::first_page;
use super::super::execute::{Ending, cleanup_table, dead_letter_stranded, to_end};
use super::super::schedule::slot_key;
use super::super::{EnqueueOptions, JobQueue, module_of, table_name};
use super::{CLEANUP_EVERY, Placement, Worker};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{NO_TENANT, PlacementId};

impl Worker {
    /// For each schedule, each database, each time slot: one database-wide job (`NO_TENANT`),
    /// deduplicated by `unique_key` - several workers running together still produce only one job per slot. For a
    /// schedule for each tenant that job, on the control database only, queues the tenants' jobs
    /// ([`EachTenant`](super::super::each_tenant::EachTenant)).
    pub(super) async fn enqueue_schedules(&self, databases: &[Placement]) -> Result<(), Error> {
        let now = Timestamp::now();
        for target in databases {
            let (placement, _, database) = target;
            self.databases.isolate(target, self.enqueue_on(*placement, database, now)).await?;
        }
        Ok(())
    }

    /// [`enqueue_schedules`](Self::enqueue_schedules) on one database.
    async fn enqueue_on(
        &self,
        placement: PlacementId,
        database: &Database,
        now: Timestamp,
    ) -> Result<(), Error> {
        for schedule in self.schedules.iter() {
            let per_tenant = schedule.is_for_each_tenant();
            if (schedule.control_only || per_tenant) && placement != crate::tenancy::MAIN_PLACEMENT
            {
                continue;
            }
            let Some(turn) = schedule.slot(now) else { continue };
            let slot = turn.at.as_unix_seconds();
            let key = (placement, schedule.name);
            {
                let last = self.last_slots.lock().map_err(|_| Error::internal("schedule lock"))?;
                if last.get(&key) == Some(&slot) {
                    continue;
                }
            }
            let module = module_of(schedule.kind).ok_or_else(|| {
                Error::internal(format!("schedule `{}` has an invalid job kind", schedule.name))
            })?;
            let module: &'static str = self
                .modules
                .iter()
                .chain(self.dormant.iter().map(|(module, _)| module))
                .find(|known| **known == module)
                .copied()
                .ok_or_else(|| Error::internal(format!("module `{module}` has no job queue")))?;
            // Module tắt: chỉ ở database có bảng của nó.
            let dormant = self.kinds_of(module).is_some();
            if dormant && !self.dormant_on(placement, database).await?.contains(&module) {
                continue;
            }
            let options = EnqueueOptions::default()
                .run_at(turn.at)
                .unique_key(slot_key(schedule.name, &turn.key));
            let payload =
                if per_tenant { first_page(schedule, &turn)? } else { schedule.payload.clone() };
            let queued = JobQueue::new(module)
                .enqueue_value(database.write(), NO_TENANT, schedule.kind, payload, options)
                .await;
            match queued {
                Ok(_) => {}
                Err(error) if dormant => {
                    self.forget(placement, module, &error);
                    continue;
                }
                Err(error) => return Err(error),
            }
            self.last_slots.lock().map_err(|_| Error::internal("schedule lock"))?.insert(key, slot);
        }
        Ok(())
    }

    /// Deletes jobs finished more than [`KEEP_COMPLETED`](super::super::execute::KEEP_COMPLETED) ago and old limiter
    /// rows ([`purge_all`](crate::throttle::purge_all)) and expired form tokens, once an hour, on every database.
    pub(super) async fn cleanup(&self, databases: &[Placement]) -> Result<(), Error> {
        {
            let mut last = self.last_cleanup.lock().map_err(|_| Error::internal("cleanup lock"))?;
            if last.is_some_and(|at| at.elapsed() < CLEANUP_EVERY) {
                return Ok(());
            }
            *last = Some(Instant::now());
        }
        // Mỗi bước, mỗi database độc lập: một bước lỗi chỉ ghi log, không bỏ các bước sau (dọn bộ đếm hạn mức) hay các
        // database sau tới lượt dọn giờ sau.
        for (placement, name, database) in databases {
            for module in &self.modules {
                let long = self.long_schedules(module);
                if let Err(error) = cleanup_table(database, module, &long).await {
                    tracing::warn!(placement = %name, module, error = %error, "purging finished jobs failed");
                }
            }
            match self.dormant_on(*placement, database).await {
                Ok(dormant) => {
                    for module in dormant {
                        let long = self.long_schedules(module);
                        if let Err(error) = cleanup_table(database, module, &long).await {
                            self.forget(*placement, module, &error);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(placement = %name, error = %error, "listing turned-off modules failed");
                }
            }
            for log in &self.sync {
                if let Err(error) = log.purge(database).await {
                    tracing::warn!(placement = %name, error = %error, "purging a sync log failed");
                }
            }
            // Chia sẻ đã kết thúc chỉ còn để sync báo thiết bị bỏ bản ghi: quá hạn giữ của sync thì xoá.
            let before = crate::time::Timestamp::now() - self.share_keep;
            if let Err(error) = crate::access::Shares::purge_ended(database, before).await {
                tracing::warn!(placement = %name, error = %error, "purging ended shares failed");
            }
            // Lịch sử job người dùng theo dõi (`kernel_job_runs`): dọn theo hạn. Lỗi chỉ ghi log như bộ đếm bên dưới.
            match super::super::runs::purge(database).await {
                Ok(deleted) if deleted > 0 => tracing::info!(deleted, "old tracked jobs purged"),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(placement = %name, error = %error, "purging old tracked jobs failed")
                }
            }
            // Mọi bảng `<module>_throttle` (mọi module, kể cả module tắt): module không phải tự nhớ dọn. Lỗi chỉ ghi
            // log: bộ đếm cũ còn lại không chặn việc dọn job.
            match crate::throttle::purge_all(database).await {
                Ok(deleted) if deleted > 0 => tracing::info!(deleted, "old limiter rows purged"),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(placement = %name, error = %error, "purging limiter tables failed")
                }
            }
            // Mọi bảng `<module>_antispam_nonces` (token form đã dùng, quá hạn), cùng cách.
            match crate::antispam::purge_all(database).await {
                Ok(deleted) if deleted > 0 => tracing::info!(deleted, "expired form tokens purged"),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(placement = %name, error = %error, "purging form token tables failed")
                }
            }
            // Thông báo đã nhận từ nhà cung cấp, quá hạn nhớ.
            match crate::inbound::purge(database).await {
                Ok(deleted) if deleted > 0 => {
                    tracing::info!(deleted, "old inbound notifications purged")
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(placement = %name, error = %error, "purging inbound notifications failed")
                }
            }
            if let Err(error) = refresh_planner_statistics(database).await {
                tracing::warn!(placement = %name, error = %error, "refreshing SQLite statistics failed");
            }
        }
        Ok(())
    }

    /// Moves jobs that ran their last attempt without recording a result to the dead-letter queue: cut off at shutdown
    /// once their hold ended, or still held by a stopped process a fifth of the lease after it ended; ends those whose
    /// worker stopped before it had (see [`to_end`]). Runs every fifth of the lease (one minute by default), not with the hourly cleanup: a job cut off
    /// at its last attempt does not wait an hour for its [`JobHandler::gave_up`]. One statement per database asks
    /// which tables have such jobs.
    pub(super) async fn dead_letter(&self, databases: &[Placement]) -> Result<(), Error> {
        {
            let every = std::cmp::max(self.lease / 5, Duration::from_millis(200));
            let mut last =
                self.last_stranded.lock().map_err(|_| Error::internal("stranded lock"))?;
            if last.is_some_and(|at| at.elapsed() < every) {
                return Ok(());
            }
            *last = Some(Instant::now());
        }
        let ending =
            Ending { registry: &self.databases, handlers: &self.handlers, sweeps: &self.sweeps };
        // Ân hạn cho job còn mang `claimed_by`: worker giữ nó có thể vừa chạy xong sát lúc hết giữ và đang ghi kết
        // quả (database bận); đưa vào dead-letter lúc đó thì việc đã xong bị ghi là hỏng. Job kẹt không cần dọn gấp.
        let grace = SignedDuration::try_from(self.lease / 5).map_err(Error::internal)?;
        let tables: Vec<String> = self.modules.iter().map(|module| table_name(module)).collect();
        for target in databases {
            let (placement, _, database) = target;
            let work = async {
                let now = Timestamp::now();
                let condition = to_end(now, now - grace);
                let busy = crate::data::busy::tables_with(database, &tables, &condition).await?;
                for (module, _) in self.modules.iter().zip(busy).filter(|(_, busy)| *busy) {
                    dead_letter_stranded(*placement, database, module, grace, ending).await?;
                }
                for module in self.dormant_on(*placement, database).await? {
                    let moved =
                        dead_letter_stranded(*placement, database, module, grace, ending).await;
                    if let Err(error) = moved {
                        self.forget(*placement, module, &error);
                    }
                }
                Ok(())
            };
            self.databases.isolate(target, work).await?;
        }
        Ok(())
    }
}

impl Worker {
    /// The schedules of `module` whose period is longer than [`KEEP_COMPLETED`](super::super::execute::KEEP_COMPLETED):
    /// (schedule name, period).
    pub(super) fn long_schedules(&self, module: &str) -> Vec<(&'static str, SignedDuration)> {
        self.schedules
            .iter()
            .filter(|schedule| module_of(schedule.kind) == Some(module))
            .filter_map(|schedule| {
                let every = SignedDuration::try_from(schedule.every).ok()?;
                (every > super::super::execute::KEEP_COMPLETED).then_some((schedule.name, every))
            })
            .collect()
    }
}

/// SQLite: `PRAGMA optimize` on the write connection, so the query planner has statistics for tables that grew since
/// the connection opened. Postgres does this itself (autovacuum `ANALYZE`).
//
// Vì sao ở đây: kết nối ghi SQLite mở suốt đời tiến trình, nên `optimize` lúc mở / lúc đóng (`connect.rs`) không thấy
// bảng lớn lên khi đang chạy — chưa có `sqlite_stat1` thì SQLite chọn sai index. Đo 17/12/2026: câu con chia sẻ của
// danh sách (`scope_on`, 165k chia sẻ của một khách) 27,8 ms → 4,9 ms sau lần `optimize` này; `optimize` mất 19 ms
// lần đầu, gần 0 khi không bảng nào cần (chỉ phân tích bảng cần, mỗi index đọc tối đa `analysis_limit` dòng).
async fn refresh_planner_statistics(database: &Database) -> Result<(), Error> {
    use sea_orm::ConnectionTrait as _;
    if database.backend() != crate::config::DatabaseBackend::Sqlite {
        return Ok(());
    }
    let connection = database.write();
    let sql = "PRAGMA optimize=0x10002";
    connection
        .execute_raw(crate::database::statement(connection.get_database_backend(), sql, []))
        .await?;
    Ok(())
}
