//! Hạn mức token mỗi ngày (UTC), đếm trong bảng `ai_usage` — dùng chung mọi tiến trình máy chủ,
//! như nhau trên SQLite và Postgres. Đếm và giới hạn theo từng khách (bước 33): khách này dùng hết
//! hạn mức không chặn khách khác.

use autoxide_kernel::db::{AllTenants, Expr, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::ai::Usage;
use uuid::Uuid;

use crate::errors;

pub(crate) mod entity {
    //! Bảng `ai_usage`: một dòng mỗi (khách, ngày UTC, việc) — lớp `db` của kernel.
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "ai_usage", scope = tenant)]
    pub(crate) struct AiUsage {
        #[record(primary_key)]
        pub id: Uuid,
        /// Khách dùng token (bước 33): handle `tenant.db()` tự lọc theo cột này.
        pub tenant_id: TenantKey,
        /// `YYYY-MM-DD` theo UTC (so sánh như chuỗi là so sánh ngày).
        pub day: String,
        /// `<module>.<việc>`, vd `content.translate`.
        pub purpose: String,
        pub input_tokens: i64,
        pub output_tokens: i64,
        pub requests: i64,
        pub updated_at: Timestamp,
    }
}

use entity::AiUsage as Row;

/// Hạn mức token mỗi ngày theo gói (mục 7 của đợt cấu hình theo khách). Gói không nêu thì
/// `AUTOXIDE_AI_DAILY_TOKEN_LIMIT`; gói nêu "không giới hạn" thì không giới hạn.
pub(crate) const DAILY_TOKENS: autoxide_kernel::unstable::entitlement::Limit =
    autoxide_kernel::unstable::entitlement::Limit::amount(
        "ai.daily_tokens",
        "Tokens (input plus output, text and embeddings together) the tenant may use per UTC day; \
         past it, AI features answer 429 `ai.quota_exceeded` until the next day. A plan that does \
         not set it keeps the server's AUTOXIDE_AI_DAILY_TOKEN_LIMIT (where `0` means no limit); in \
         a plan `0` allows no tokens and unlimited lifts the limit. Read by module `ai` when it is \
         called, not reserved.",
        "tokens per day",
    );

/// Sổ đếm token. Không giữ database: database là của khách, đi theo `TenantContext`.
pub(crate) struct UsageBook {
    /// Hạn mức mặc định mỗi khách mỗi ngày (`AUTOXIDE_AI_DAILY_TOKEN_LIMIT`); `0`: không giới hạn.
    limit: u64,
    /// Gói của khách (`plans`): hạn mức `ai.daily_tokens` thay mặc định. `None` trong test dựng tay.
    entitlements: Option<autoxide_kernel::unstable::entitlement::EntitlementsHandle>,
}

pub(crate) fn today() -> String {
    Timestamp::now().format("%Y-%m-%d").to_string()
}

impl UsageBook {
    pub(crate) fn new(limit: u64) -> Self {
        UsageBook { limit, entitlements: None }
    }

    /// Đọc hạn mức theo gói của khách qua `entitlements`.
    pub(crate) fn with_entitlements(
        mut self,
        entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    ) -> Self {
        self.entitlements = Some(entitlements);
        self
    }

    /// Hạn mức mỗi ngày của khách `tenant`; `None`: không giới hạn. Gói nêu `ai.daily_tokens` thì theo gói (kể cả
    /// "không giới hạn"); không nêu, hay khách không có gói, thì biến chung (`0` = không giới hạn). Ảnh chụp gói
    /// của `plans` có cache ngắn, không thêm truy vấn mỗi lời gọi.
    pub(crate) async fn limit_for(&self, tenant: &TenantContext) -> Result<Option<u64>, Error> {
        if let Some(entitlements) = &self.entitlements {
            let snapshot = entitlements.snapshot(tenant.id()).await?;
            if !snapshot.unrestricted
                && let Some(planned) = snapshot.limits.get(DAILY_TOKENS.key())
            {
                return Ok(planned.map(|tokens| u64::try_from(tokens).unwrap_or(0)));
            }
        }
        Ok((self.limit > 0).then_some(self.limit))
    }

    /// Tổng token (vào + ra) khách `tenant` đã dùng hôm nay.
    pub(crate) async fn used_today(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let rows = tenant.db().read().find::<Row>().filter(Row::DAY.eq(today())).all().await?;
        Ok(rows
            .iter()
            .map(|row| u64::try_from(row.input_tokens + row.output_tokens).unwrap_or(0))
            .sum())
    }

    /// Lỗi `ai.quota_exceeded` nếu hôm nay khách `tenant` đã hết hạn mức.
    pub(crate) async fn check(&self, tenant: &TenantContext) -> Result<(), Error> {
        if let Some(limit) = self.limit_for(tenant).await?
            && self.used_today(tenant).await? >= limit
        {
            return Err(errors::quota_exceeded());
        }
        Ok(())
    }

    /// Cộng `usage` (và một lời gọi) vào dòng hôm nay của `purpose`. Cộng bằng một câu `UPDATE`
    /// (`cột = cột + n`) nên nhiều tiến trình cùng cộng không mất số; chưa có dòng thì thêm,
    /// thêm trùng (một tiến trình khác vừa thêm) thì cộng lại.
    pub(crate) async fn record(
        &self,
        tenant: &TenantContext,
        purpose: &str,
        usage: Usage,
    ) -> Result<(), Error> {
        let day = today();
        let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
        let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
        for _ in 0..3 {
            if self.add(tenant, &day, purpose, input, output).await? {
                return Ok(());
            }
            let row = Row {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                day: day.clone(),
                purpose: purpose.to_owned(),
                input_tokens: input,
                output_tokens: output,
                requests: 1,
                updated_at: Timestamp::now(),
            };
            // Thêm trùng (một tiến trình khác vừa thêm dòng hôm nay) thì không thêm gì: vòng sau cộng vào dòng đó.
            let transaction = tenant.db().begin_write().await?;
            let inserted = transaction
                .insert(row)
                .on_conflict_do_nothing([Row::TENANT_ID.key(), Row::DAY.key(), Row::PURPOSE.key()])
                .exec()
                .await?;
            transaction.commit().await?;
            if inserted == 1 {
                return Ok(());
            }
        }
        Err(Error::internal("could not record AI token usage"))
    }

    async fn add(
        &self,
        tenant: &TenantContext,
        day: &str,
        purpose: &str,
        input: i64,
        output: i64,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let changed = transaction
            .update::<Row>()
            .set_expr(Row::INPUT_TOKENS, Row::INPUT_TOKENS.expr() + Expr::value(input))
            .set_expr(Row::OUTPUT_TOKENS, Row::OUTPUT_TOKENS.expr() + Expr::value(output))
            .set_expr(Row::REQUESTS, Row::REQUESTS.expr() + Expr::value(1))
            .set(Row::UPDATED_AT, Timestamp::now())
            .filter(Row::DAY.eq(day.to_owned()))
            .filter(Row::PURPOSE.eq(purpose.to_owned()))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(changed > 0)
    }

    /// Xoá dòng cũ hơn `days` ngày của mọi khách trên database của `sweep` (index `_sweep_idx`).
    pub(crate) async fn prune(&self, sweep: AllTenants<'_>, days: u32) -> Result<u64, Error> {
        let cutoff = (Timestamp::now() - Duration::from_hours(24 * i64::from(days)))
            .format("%Y-%m-%d")
            .to_string();
        let transaction = sweep.begin_write().await?;
        let removed = transaction.delete::<Row>().filter(Row::DAY.lt(cutoff)).exec().await?;
        transaction.commit().await?;
        Ok(removed)
    }
}

/// Job dọn dòng cũ của `ai_usage`.
pub(crate) const PRUNE: &str = "ai.prune_usage";

pub(crate) struct Prune {
    pub book: std::sync::Arc<UsageBook>,
    pub days: u32,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Prune {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.all_tenants("AI usage rows past retention, every tenant");
        let removed = self.book.prune(sweep, self.days).await?;
        if removed > 0 {
            tracing::info!(removed, "old AI usage rows removed");
        }
        Ok(())
    }
}
