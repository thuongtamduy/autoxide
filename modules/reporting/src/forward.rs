//! Chặng 2 — đẩy số liệu lên kho của cây (lịch `reporting.forward`, chạy trên TỪNG database) và
//! dọn kho cục bộ (lịch `reporting.prune_local`).
//!
//! Không có transaction xuyên hai database, nên mỗi lô đi theo khuôn "ghi đích idempotent rồi đánh
//! dấu nguồn": một transaction ở database của khách gốc chèn số liệu (trùng thì bỏ qua) và chỉ cộng
//! vào `reporting_daily` dòng thật sự được chèn; commit xong mới đặt `forwarded_at` ở database
//! nguồn. Chết giữa hai bước → lần sau đẩy lại, unique chặn đếm hai lần.
//!
//! Đẩy theo cờ `forwarded_at IS NULL`, không theo "id lớn hơn lần trước": id UUIDv7 sinh lúc ghi,
//! dòng id nhỏ có thể commit muộn hơn dòng id lớn.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::ensure_serving;

use crate::cross_tenant::{self, FORWARD_FACTS};
use crate::entity::{DailyRow, DimensionRow, FactRow, LocalFactRow};
use crate::service::Reporting;

/// Loại job (và tên lịch) đẩy số liệu.
pub(crate) const FORWARD: &str = "reporting.forward";
/// Loại job (và tên lịch) dọn số liệu cục bộ đã đẩy.
pub(crate) const PRUNE_LOCAL: &str = "reporting.prune_local";

pub(crate) struct ForwardJob(pub Arc<Reporting>);

#[autoxide_kernel::async_trait]
impl JobHandler for ForwardJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&FORWARD_FACTS)?;
        self.0.forward_database(all).await.map(|_| ())
    }
}

pub(crate) struct PruneLocalJob(pub Arc<Reporting>);

#[autoxide_kernel::async_trait]
impl JobHandler for PruneLocalJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&cross_tenant::PRUNE_LOCAL)?;
        self.0.prune_local(all).await.map(|_| ())
    }
}

impl Reporting {
    /// Đẩy mọi số liệu chưa đẩy của database của `all` lên kho của cây tương ứng; trả số dòng đã đẩy.
    /// Khách cùng gốc đi cùng nhau, gốc nối tiếp nhau (không mở nhiều database cùng lúc). Gốc đang
    /// bảo trì: số liệu của cây đó chờ lần sau, các cây khác vẫn đẩy.
    pub(crate) async fn forward_database(&self, all: AllTenants<'_>) -> Result<u64, Error> {
        // Danh sách quyết khách nào còn việc: đọc bản đã commit mới nhất (bản sao trễ bỏ sót số liệu vừa ghi tới lượt
        // sau).
        let tenants: Vec<(TenantKey,)> = all
            .read_latest()
            .find::<LocalFactRow>()
            .filter(LocalFactRow::FORWARDED_AT.is_null())
            .select((LocalFactRow::TENANT_ID,))
            .group_by(LocalFactRow::TENANT_ID)
            .all()
            .await?;
        let mut by_root: BTreeMap<TenantId, Vec<TenantId>> = BTreeMap::new();
        for (tenant,) in tenants {
            let tenant = TenantId::from_uuid(tenant.as_uuid());
            by_root.entry(self.root_of(tenant).await?).or_default().push(tenant);
        }
        let mut moved = 0;
        for (root, sources) in by_root {
            let store = match self.store(root, &FORWARD_FACTS).await {
                Ok(store) => store,
                Err(error) => {
                    tracing::info!(%root, %error, "the report store is not available; facts wait");
                    continue;
                }
            };
            for source in sources {
                let source = match self.tenants.open_other_tenant(source, &FORWARD_FACTS).await {
                    Ok(source) => source,
                    Err(error) => {
                        tracing::warn!(tenant_id = %source, %error, "reporting forward skipped a tenant");
                        continue;
                    }
                };
                moved += self.forward_tenant(&source, &store).await?;
            }
        }
        Ok(moved)
    }

    /// Ngữ cảnh của khách gốc `root` (chủ kho), khi kho phục vụ được; mở vì lý do `reason`.
    pub(crate) async fn store(
        &self,
        root: TenantId,
        reason: &CrossTenant,
    ) -> Result<TenantContext, Error> {
        let store = self.tenants.open_other_tenant(root, reason).await?;
        ensure_serving(&store).map_err(|_| crate::service::store_unavailable())?;
        Ok(store)
    }

    /// Đẩy số liệu chưa đẩy của khách `source` vào kho `store`, theo lô.
    async fn forward_tenant(
        &self,
        source: &TenantContext,
        store: &TenantContext,
    ) -> Result<u64, Error> {
        let db = source.db();
        let mut moved = 0;
        loop {
            // Lô quyết "hết việc" và dòng sẽ đánh dấu: đọc bản đã commit mới nhất.
            let batch = db
                .read_latest()
                .find::<LocalFactRow>()
                .filter(LocalFactRow::FORWARDED_AT.is_null())
                .order_asc(LocalFactRow::ID)
                .limit(self.config.forward_batch)
                .all()
                .await?;
            if batch.is_empty() {
                return Ok(moved);
            }
            let ids: Vec<uuid::Uuid> = batch.iter().map(|row| row.id).collect();
            let full = batch.len() as u64 == self.config.forward_batch;
            write_store(store, &batch).await?;
            // Đích đã commit: giờ mới đánh dấu nguồn.
            let tx = db.begin_write().await?;
            tx.update::<LocalFactRow>()
                .set(LocalFactRow::FORWARDED_AT, Some(now()))
                .filter(LocalFactRow::ID.is_in(ids))
                .exec()
                .await?;
            tx.commit().await?;
            moved += batch.len() as u64;
            if !full {
                return Ok(moved);
            }
        }
    }

    /// Xoá số liệu cục bộ đã đẩy quá hạn giữ ở database của `all`; trả số dòng đã xoá.
    pub(crate) async fn prune_local(&self, all: AllTenants<'_>) -> Result<u64, Error> {
        let cutoff = now() - Duration::from_hours(24 * self.config.local_retention_days);
        // Handle mọi khách (lý do `reporting.prune_local`): hạn giữ là của cả bản cài, cố ý không lọc theo khách.
        let tx = all.begin_write().await?;
        let deleted = tx
            .delete::<LocalFactRow>()
            .filter(LocalFactRow::FORWARDED_AT.lt(Some(cutoff)))
            .exec()
            .await?;
        tx.commit().await?;
        Ok(deleted)
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// Một transaction ở database của khách gốc: chèn từng số liệu (trùng thì bỏ qua), số liệu thật sự
/// được chèn thì ghi chiều và cộng vào tổng theo ngày.
async fn write_store(store: &TenantContext, batch: &[LocalFactRow]) -> Result<(), Error> {
    let root = TenantKey::from(store.id());
    let tx = store.db().begin_write().await?;
    let received = now();
    for row in batch {
        let fact = FactRow {
            id: row.id,
            tenant_id: root,
            source_tenant_id: row.tenant_id.as_uuid(),
            kind: row.kind.clone(),
            org_id: row.org_id,
            occurred_at: row.occurred_at,
            local_day: row.local_day,
            amount_minor: row.amount_minor,
            amount_currency: row.amount_currency.clone(),
            quantity: row.quantity,
            dimensions: row.dimensions.clone(),
            received_at: received,
        };
        // Trùng (đẩy lại, hay hai lần đẩy chạy cùng lúc) thì bỏ qua. Không nêu cột (`ON CONFLICT DO NOTHING`): khoá
        // chính `id` và unique `(tenant_id, source_tenant_id, id)` đều có thể đụng khi hai lần đẩy chạy cùng lúc;
        // Postgres chỉ bỏ qua đúng ràng buộc đã nêu (test `daily_rollup_equals_sum_of_facts` bắt ca này).
        let inserted = tx.insert(fact).on_conflict_do_nothing([]).exec().await?;
        if inserted != 1 {
            continue;
        }
        let dimensions: BTreeMap<String, String> =
            serde_json::from_str(&row.dimensions).map_err(Error::internal)?;
        if !dimensions.is_empty() {
            let rows = dimensions.into_iter().map(|(name, value)| DimensionRow {
                tenant_id: root,
                fact_id: row.id,
                name,
                value,
            });
            tx.insert_many(rows).exec().await?;
        }
        add_daily(&tx, root, row).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Cộng một số liệu vào dòng tổng theo ngày: tạo dòng 0 nếu chưa có (trùng thì bỏ qua), rồi cộng
/// bằng `UPDATE … SET x = x + ?` — hai câu chạy như nhau trên SQLite và Postgres, không dùng
/// `INSERT OR REPLACE` (chỉ SQLite, và xoá dòng cũ).
async fn add_daily(tx: &TenantTx, root: TenantKey, row: &LocalFactRow) -> Result<(), Error> {
    let currency = row.amount_currency.clone().unwrap_or_default();
    let source = row.tenant_id.as_uuid();
    let zero = DailyRow {
        tenant_id: root,
        source_tenant_id: source,
        org_id: row.org_id,
        kind: row.kind.clone(),
        local_day: row.local_day,
        currency: currency.clone(),
        amount_minor: 0,
        quantity: 0,
        fact_count: 0,
    };
    tx.insert(zero)
        .on_conflict_do_nothing([
            DailyRow::TENANT_ID.key(),
            DailyRow::SOURCE_TENANT_ID.key(),
            DailyRow::ORG_ID.key(),
            DailyRow::KIND.key(),
            DailyRow::LOCAL_DAY.key(),
            DailyRow::CURRENCY.key(),
        ])
        .exec()
        .await?;
    tx.update::<DailyRow>()
        .set_expr(
            DailyRow::AMOUNT_MINOR,
            DailyRow::AMOUNT_MINOR.expr() + Expr::value(row.amount_minor.unwrap_or(0)),
        )
        .set_expr(
            DailyRow::QUANTITY,
            DailyRow::QUANTITY.expr() + Expr::value(row.quantity.unwrap_or(0)),
        )
        .set_expr(DailyRow::FACT_COUNT, DailyRow::FACT_COUNT.expr() + Expr::value(1_i64))
        .filter(DailyRow::SOURCE_TENANT_ID.eq(source))
        .filter(DailyRow::ORG_ID.eq(row.org_id))
        .filter(DailyRow::KIND.eq(row.kind.clone()))
        .filter(DailyRow::LOCAL_DAY.eq(row.local_day))
        .filter(DailyRow::CURRENCY.eq(currency))
        .exec()
        .await?;
    Ok(())
}
