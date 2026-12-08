//! Lịch của module, chạy trên TỪNG database:
//!
//! - `automations.tick` (mỗi `AUTOXIDE_AUTOMATIONS_TICK_SECONDS`): luật đang bật tới hạn chạy theo
//!   lịch (`next_run_at <= bây giờ`, index quét `(status, next_run_at)`). Mỗi luật: dời `next_run_at`
//!   sang mốc kế bằng một câu `UPDATE … WHERE next_run_at = <mốc cũ>` (hai worker không cùng lấy),
//!   rồi ghi lần chạy với khoá `schedule:<mốc>` — chạy lại cũng không thành hai lần.
//! - `automations.prune` (mỗi ngày): xoá nhật ký lần chạy đã xong quá
//!   `AUTOXIDE_AUTOMATIONS_RUN_RETENTION_DAYS` ngày, cùng khoá chống chạy trùng của chúng.

use autoxide_kernel::time::{Duration, TimeZone, Timestamp};
use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use serde_json::json;

use super::{FAILED, SKIPPED, SUCCEEDED, Start};
use crate::definition::Trigger;
use crate::entity::{run, run_key};
use crate::service::rules::{ACTIVE, Rule, parse_json};
use crate::service::{Automations, now};

/// Loại job (và tên lịch) tìm luật tới hạn.
pub(crate) const TICK: &str = "automations.tick";
/// Loại job (và tên lịch) dọn nhật ký cũ.
pub(crate) const PRUNE: &str = "automations.prune";
/// Số luật tới hạn xử lý trong một lần quét (còn nữa thì lần sau).
const TICK_BATCH: u64 = 200;

pub(crate) struct TickJob(pub Arc<Automations>);

#[autoxide_kernel::async_trait]
impl JobHandler for TickJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.tick(&job.sweep_all_tenants(&crate::cross_tenant::TICK)?).await
    }
}

pub(crate) struct PruneJob(pub Arc<Automations>);

#[autoxide_kernel::async_trait]
impl JobHandler for PruneJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.prune(&job.sweep_all_tenants(&crate::cross_tenant::PRUNE)?).await
    }
}

impl Automations {
    /// Chạy các luật tới hạn của `database` (mọi khách ở database đó).
    pub(crate) async fn tick(&self, database: &AllTenants<'_>) -> Result<(), Error> {
        let now = now();
        // tenant-scope: việc nền quét mọi khách của database, chủ ý không lọc khách; mỗi luật sau đó chạy qua
        // `TenantContext` của đúng khách. Đọc bản vừa commit (`read_latest`): danh sách này dẫn tới lần ghi (dời mốc,
        // chạy luật), bản sao trễ có thể đưa lại luật vừa được sửa hay vừa tắt.
        let due = database
            .read_latest()
            .find::<Rule>()
            .filter(Rule::STATUS.eq(ACTIVE.to_owned()))
            .filter(Rule::NEXT_RUN_AT.lte(Some(now)))
            .order_asc(Rule::NEXT_RUN_AT)
            .limit(TICK_BATCH)
            .all()
            .await?;
        for rule in due {
            let tenant_id = TenantId::from_uuid(rule.tenant_id.as_uuid());
            let tenant = match self
                .tenants
                .open_other_tenant(tenant_id, &crate::cross_tenant::TICK)
                .await
            {
                Ok(tenant) => tenant,
                Err(error) => {
                    tracing::info!(rule_id = %rule.id, %error, "tenant not available; the rule waits");
                    // Dời mốc (một giờ) thay vì để luật nằm mãi đầu lượt quét: đủ `TICK_BATCH` luật như
                    // vậy (khách bị xoá, tạm ngưng) thì không luật nào khác của database được chạy nữa.
                    if let Err(error) = defer(database, &rule, now).await {
                        tracing::warn!(rule_id = %rule.id, %error, "could not defer an automation rule");
                    }
                    continue;
                }
            };
            if let Err(error) = self.fire(&tenant, &rule, now).await {
                // Một luật lỗi không chặn các luật khác; lần quét sau thử lại (mốc chưa dời).
                tracing::warn!(rule_id = %rule.id, %error, "a scheduled automation rule failed to start");
            }
        }
        Ok(())
    }

    /// Một luật tới hạn: dời mốc, rồi kích hoạt theo loại.
    async fn fire(&self, tenant: &TenantContext, rule: &Rule, now: Timestamp) -> Result<(), Error> {
        let Some(slot) = rule.next_run_at else { return Ok(()) };
        let mut errors = Vec::new();
        let Some((trigger, _)) = Trigger::parse(&parse_json(&rule.trigger), "trigger", &mut errors)
        else {
            // Kích hoạt lưu không đọc được nữa: bỏ mốc (luật không còn tới hạn) thay vì để nó nằm mãi đầu
            // lượt quét. Sửa luật thì mốc được tính lại.
            // Tạm dừng luật: người dùng thấy qua trạng thái và event `automations.rule_paused`.
            tracing::warn!(rule_id = %rule.id, "a scheduled automation rule has an unreadable trigger");
            let transaction = tenant.db().begin_write().await?;
            transaction
                .update::<Rule>()
                .set(Rule::NEXT_RUN_AT, None)
                .filter(Rule::ID.eq(rule.id))
                .filter(Rule::NEXT_RUN_AT.eq(Some(slot)))
                .exec()
                .await?;
            self.pause(&transaction, tenant, rule, "trigger_invalid").await?;
            transaction.commit().await?;
            return Ok(());
        };
        let zone = TimeZone::get(&rule.timezone).unwrap_or(TimeZone::UTC);
        let next = trigger.next_run(now, &zone);
        // Chỉ một worker dời được mốc này.
        let transaction = tenant.db().begin_write().await?;
        let moved = transaction
            .update::<Rule>()
            .set(Rule::NEXT_RUN_AT, next)
            .filter(Rule::ID.eq(rule.id))
            .filter(Rule::NEXT_RUN_AT.eq(Some(slot)))
            .exec()
            .await?;
        transaction.commit().await?;
        if moved == 0 {
            return Ok(());
        }
        match trigger {
            Trigger::Schedule(_) => {
                let start = Start {
                    trigger_key: format!("schedule:{}", slot.to_rfc3339()),
                    event: None,
                    context: json!({
                        "event": {"scheduled_at": slot},
                        "trigger": {"type": "schedule", "scheduled_at": slot},
                    }),
                    depth: 1,
                    triggered_by: None,
                    skip: None,
                };
                if super::triggers::holds(rule, &start.context) {
                    self.start_run(tenant, rule, start).await?;
                }
                Ok(())
            }
            Trigger::Metric(metric) => self.check_metric(tenant, rule, &metric, slot, &zone).await,
            Trigger::Event { .. } | Trigger::Manual => Ok(()),
        }
    }

    /// Xoá nhật ký lần chạy đã xong quá hạn lưu của `database`.
    pub(crate) async fn prune(&self, database: &AllTenants<'_>) -> Result<(), Error> {
        prune(self.config.run_retention_days, database).await
    }
}

/// Job dọn nhật ký khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng việc với lúc
/// bật, chỉ cần số ngày giữ — nhật ký lần chạy giữ dữ liệu event (có thể là dữ liệu cá nhân), không được giữ quá hạn
/// chỉ vì module tắt.
pub(crate) struct DormantPrune {
    pub run_retention_days: i64,
}

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPrune {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        prune(self.run_retention_days, &job.sweep_all_tenants(&crate::cross_tenant::PRUNE)?).await
    }
}

/// Xoá nhật ký lần chạy đã xong quá `run_retention_days` ngày của `database`, cùng khoá chống chạy trùng và số liệu cũ.
async fn prune(run_retention_days: i64, database: &AllTenants<'_>) -> Result<(), Error> {
    let before = now() - Duration::from_hours(24 * run_retention_days);
    // tenant-scope: việc nền quét mọi khách của database, chủ ý không lọc khách (dọn theo hạn lưu).
    // Mỗi bảng một transaction ngắn (như các câu DELETE riêng trước đây): không giữ khoá ghi (SQLite: cả
    // database) suốt lượt dọn.
    let transaction = database.begin_write().await?;
    let deleted = transaction
        .delete::<run::Model>()
        .filter(run::Model::CREATED_AT.lt(before))
        .filter(run::Model::STATUS.is_in([
            SUCCEEDED.to_owned(),
            FAILED.to_owned(),
            SKIPPED.to_owned(),
        ]))
        .exec()
        .await?;
    transaction.commit().await?;
    let transaction = database.begin_write().await?;
    transaction
        .delete::<run_key::Model>()
        .filter(run_key::Model::CREATED_AT.lt(before))
        .exec()
        .await?;
    transaction.commit().await?;
    crate::metrics::record::prune_metrics(database).await?;
    tracing::info!(runs = deleted, "old automation runs removed");
    Ok(())
}

/// Dời mốc của luật `rule` (khách không mở được) một giờ, để nó không nằm mãi đầu lượt quét.
async fn defer(database: &AllTenants<'_>, rule: &Rule, now: Timestamp) -> Result<(), Error> {
    // tenant-scope: khách của luật không mở được; chỉ dời mốc của chính dòng này theo ID.
    let transaction = database.begin_write().await?;
    transaction
        .update::<Rule>()
        .set(Rule::NEXT_RUN_AT, Some(now + Duration::from_hours(1)))
        .filter(Rule::ID.eq(rule.id))
        .filter(Rule::NEXT_RUN_AT.eq(rule.next_run_at))
        .exec()
        .await?;
    transaction.commit().await
}
