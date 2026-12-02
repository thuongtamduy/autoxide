//! Ghi số liệu: cộng số liệu báo cáo của event theo giờ UTC (chỉ loại có luật dùng), ghi mẫu của số
//! liệu tóm tắt, dọn số liệu cũ.

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::report::FactSource;
use jiff::SignedDuration;

use super::hour_of;
use crate::entity::{metric_hour, metric_seen, rule};
use crate::service::{Automations, now};

/// Giữ số liệu theo giờ bao lâu (đủ cho mức nền 4 tuần).
const KEEP_DAYS: i64 = 60;
/// Nhớ event số liệu đã cộng bao lâu (event được giao lại trong khoảng này).
const SEEN_DAYS: i64 = 7;

/// Bộ nhận event của một nguồn số liệu báo cáo.
pub(crate) struct FactHandler {
    pub source: FactSource,
}

#[async_trait::async_trait]
impl EventHandler for FactHandler {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let tenant = &event.tenant;
        // Chỉ cộng loại mà khách có luật `metric` dùng (một câu trên index của kích hoạt).
        let mut wanted = Vec::new();
        let read = tenant.db().read();
        for kind in self.source.kinds() {
            let used = read
                .find::<rule::Model>()
                .filter(rule::Model::TRIGGER_TYPE.eq("metric".to_owned()))
                .filter(rule::Model::TRIGGER_REF.eq(Some(format!("fact:{}", kind.kind))))
                .exists()
                .await?;
            if used {
                wanted.push(kind.kind);
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let facts: Vec<_> = self
            .source
            .extract(event)?
            .into_iter()
            .filter(|fact| wanted.contains(&fact.kind))
            .collect();
        if facts.is_empty() {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        // Nhận lại event không cộng hai lần.
        let seen = transaction
            .insert(metric_seen::Model {
                tenant_id: TenantKey::new(tenant.id()),
                event_id: event.id,
                created_at: now(),
            })
            .on_conflict_do_nothing([
                metric_seen::Model::TENANT_ID.key(),
                metric_seen::Model::EVENT_ID.key(),
            ])
            .exec()
            .await?;
        if seen == 0 {
            transaction.rollback().await?;
            return Ok(());
        }
        for fact in facts {
            let (value, currency) = match (fact.amount, fact.quantity) {
                (Some(amount), _) => (amount.minor(), amount.currency().code().to_owned()),
                (None, Some(quantity)) => (quantity, String::new()),
                (None, None) => (0, String::new()),
            };
            let source = format!("fact:{}", fact.kind);
            add(&transaction, tenant, &source, hour_of(fact.occurred_at), &currency, value).await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// Cộng `value` vào giờ `hour` của `source`: tạo dòng 0 nếu chưa có, rồi cộng — chạy giống nhau trên
/// SQLite và Postgres, hai lần ghi đồng thời không mất số.
async fn add(
    transaction: &TenantTx,
    tenant: &TenantContext,
    source: &str,
    hour: Timestamp,
    currency: &str,
    value: i64,
) -> Result<(), Error> {
    use metric_hour::Model as Hour;
    ensure_row(transaction, tenant, source, hour, currency).await?;
    transaction
        .update::<Hour>()
        .set_expr(Hour::VALUE, Hour::VALUE.expr() + autoxide_kernel::db::Expr::value(value))
        .set_expr(Hour::SAMPLES, Hour::SAMPLES.expr() + autoxide_kernel::db::Expr::value(1))
        .filter(Hour::SOURCE.eq(source.to_owned()))
        .filter(Hour::HOUR.eq(hour))
        .filter(Hour::CURRENCY.eq(currency.to_owned()))
        .exec()
        .await?;
    Ok(())
}

async fn ensure_row(
    transaction: &TenantTx,
    tenant: &TenantContext,
    source: &str,
    hour: Timestamp,
    currency: &str,
) -> Result<(), Error> {
    use metric_hour::Model as Hour;
    transaction
        .insert(Hour {
            tenant_id: TenantKey::new(tenant.id()),
            source: source.to_owned(),
            hour,
            currency: currency.to_owned(),
            value: 0,
            samples: 0,
        })
        .on_conflict_do_nothing([
            Hour::TENANT_ID.key(),
            Hour::SOURCE.key(),
            Hour::HOUR.key(),
            Hour::CURRENCY.key(),
        ])
        .exec()
        .await?;
    Ok(())
}

impl Automations {
    /// Ghi mẫu đọc `value` của số liệu tóm tắt `source` ở giờ `hour` (đọc lại trong cùng giờ thì
    /// thay mẫu cũ).
    pub(crate) async fn record_sample(
        &self,
        tenant: &TenantContext,
        source: &str,
        hour: Timestamp,
        currency: &str,
        value: i64,
    ) -> Result<(), Error> {
        use metric_hour::Model as Hour;
        let transaction = tenant.db().begin_write().await?;
        ensure_row(&transaction, tenant, source, hour, currency).await?;
        transaction
            .update::<Hour>()
            .set(Hour::VALUE, value)
            .set(Hour::SAMPLES, 1)
            .filter(Hour::SOURCE.eq(source.to_owned()))
            .filter(Hour::HOUR.eq(hour))
            .filter(Hour::CURRENCY.eq(currency.to_owned()))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Dọn số liệu theo giờ và dấu event đã cộng quá hạn của `database`.
    pub(crate) async fn prune_metrics(&self, database: &AllTenants<'_>) -> Result<(), Error> {
        let now = now();
        // tenant-scope: việc nền quét mọi khách của database, chủ ý không lọc khách (dọn theo hạn lưu).
        // Mỗi bảng một transaction ngắn (như các câu DELETE riêng trước đây): không giữ khoá ghi (SQLite: cả
        // database) suốt lượt dọn.
        let transaction = database.begin_write().await?;
        transaction
            .delete::<metric_hour::Model>()
            .filter(metric_hour::Model::HOUR.lt(now - SignedDuration::from_hours(24 * KEEP_DAYS)))
            .exec()
            .await?;
        transaction.commit().await?;
        let transaction = database.begin_write().await?;
        transaction
            .delete::<metric_seen::Model>()
            .filter(
                metric_seen::Model::CREATED_AT.lt(now - SignedDuration::from_hours(24 * SEEN_DAYS)),
            )
            .exec()
            .await?;
        transaction.commit().await
    }
}
