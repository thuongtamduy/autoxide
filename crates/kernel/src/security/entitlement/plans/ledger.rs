//! The usage ledger: atomic hold / confirm / release of `count` / `amount` limits, metered usage per month,
//! expiry of stale holds, and reconciliation with the modules' real counters.
//!
//! A hold is one control-plane write transaction: insert the `kernel_usage_holds` row (`held`, with an expiry),
//! make sure the `kernel_usage` row exists, then add to `used` with `Update::adjust` capped at the limit — the
//! condition is in the `WHERE`, not "read, check, write", so N requests at once cannot pass the limit together.
//! The level comes from the tenant's entitlements (possibly cached); the atomic part is `adjust`.

use std::collections::BTreeMap;
use std::sync::Arc;

use uuid::Uuid;

use super::PlanService;
use super::rows::{HoldRow, TenantPlanRow, UsageRecordRow, UsageRow};
use crate::db::{Bounds, Cond, Handle, InTenant, Queries as _, TenantKey, TenantTx, count};
use crate::entitlement::{
    Limit, LimitKind, UsageCounter, hold_missing, limit_exceeded, quota_exhausted, reference_reused,
};
use crate::error::Error;
use crate::tenancy::{CrossTenant, TenantId, TenantStatus};
use crate::time::{Duration, Timestamp};

/// `period_start` of a `count` / `amount` limit (they have no period).
pub(crate) const NO_PERIOD: &str = "0000-00-00";

/// How long a hold lives before the upkeep job gives it back (the module died between reserving and writing).
const HOLD: Duration = Duration::from_mins(15);

/// Holds given back per upkeep run.
const EXPIRE_BATCH: u64 = 500;

/// Metered records older than this are deleted (a repeated record only arrives within minutes).
const RECORDS_KEPT: Duration = Duration::from_days(62);

/// Holds given back are kept this long (a late repeated `release` finds them), then deleted.
const RELEASED_KEPT: Duration = Duration::from_days(1);

/// Attempts to reconcile one limit in one run while the ledger keeps changing during the count.
const RECONCILE_ATTEMPTS: usize = 3;

/// Why the plans read the assignments and the ledger of every tenant.
pub(super) const UPKEEP: CrossTenant = CrossTenant::new(
    "kernel.plan_upkeep",
    "Give back expired limit holds, reconcile usage, forget gone tenants, find tenants near a limit and describe \
     the plans and usage of a page of the tenant list, for every tenant.",
);

/// First day of the month (UTC) holding `at`, as `YYYY-MM-DD`.
pub(crate) fn month_start(at: Timestamp) -> String {
    at.date_utc().first_of_month().to_string()
}

/// Seconds from `at` to the start of the next month (UTC), at least 1.
pub(crate) fn seconds_to_next_month(at: Timestamp) -> u64 {
    let next =
        at.date_utc().first_of_month().checked_add_months(1).map(|first| first.start_of_day_utc());
    next.map_or(1, |next| u64::try_from(next.since(at).as_secs()).unwrap_or(1).max(1))
}

/// Amounts in use of one tenant: limit key -> used (the current month for a `metered` limit).
pub(crate) type Usage = BTreeMap<String, i64>;

/// A reference must be 1 to 200 bytes and a key at most 128 (the columns: Postgres refuses longer, SQLite would
/// not), and an amount above 0.
fn check_input(key: &str, amount: i64, reference: &str) -> Result<(), Error> {
    if amount <= 0 || reference.is_empty() || reference.len() > 200 || key.len() > 128 {
        return Err(Error::internal(format!(
            "`{key}` needs an amount above 0, a key of at most 128 bytes and a reference of 1 to 200 bytes"
        )));
    }
    Ok(())
}

impl PlanService {
    /// See [`Entitlements::reserve`](crate::entitlement::Entitlements::reserve); a part's key
    /// (`<key>.<part>`) the plan does not set only records usage.
    pub(super) async fn reserve_key(
        &self,
        tenant: TenantId,
        key: &str,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        check_input(key, amount, reference)?;
        let entitlements = self.snapshot(tenant).await?;
        // Khách không giới hạn: không ghi sổ (gán gói thì đối soát đếm lại ngay).
        if entitlements.unrestricted {
            return Ok(());
        }
        let ceiling = entitlements.limit(key).unwrap_or(i64::MAX);
        let at = Timestamp::now();
        let id = TenantKey::new(tenant);
        // Handle của chính khách trên database điều khiển: lọc khách tự động, không tính là quét mọi khách.
        let plane = self.plane();
        let db = plane.tenant(tenant);
        let transaction = db.begin_write().await?;
        let inserted = transaction
            .insert(HoldRow {
                id: Uuid::now_v7(),
                tenant_id: id,
                limit_key: key.to_owned(),
                reference: reference.to_owned(),
                amount,
                status: "held".to_owned(),
                expires_at: at + HOLD,
                created_at: at,
                updated_at: at,
            })
            .on_conflict_do_nothing([
                HoldRow::TENANT_ID.key(),
                HoldRow::LIMIT_KEY.key(),
                HoldRow::REFERENCE.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            // Gọi lại cùng `reference`: cùng lượng và còn giữ → không giữ thêm.
            let existing =
                transaction.find::<HoldRow>().filter(hold_of(id, key, reference)).one().await?;
            return match existing {
                Some(row) if row.status == "released" => {
                    // Đã trả rồi giữ lại cùng `reference` (vd khôi phục bản ghi): giữ như mới.
                    transaction
                        .delete::<HoldRow>()
                        .filter(HoldRow::ID.eq(row.id))
                        .filter(HoldRow::TENANT_ID.eq(id))
                        .exec()
                        .await?;
                    transaction.commit().await?;
                    Box::pin(self.reserve_key(tenant, key, amount, reference)).await
                }
                Some(row) if row.amount == amount => Ok(()),
                _ => Err(reference_reused(reference, key)),
            };
        }
        ensure_usage(&transaction, id, key, NO_PERIOD).await?;
        let changed = transaction
            .update::<UsageRow>()
            .adjust(UsageRow::USED, amount, Bounds::new(0, ceiling))
            .set(UsageRow::UPDATED_AT, at)
            .filter(usage_of(id, key, NO_PERIOD))
            .exec()
            .await?;
        if changed == 0 {
            drop(transaction);
            let used = self.used(tenant, key, NO_PERIOD).await?;
            return Err(limit_exceeded(key, used, ceiling));
        }
        transaction.commit().await?;
        Ok(())
    }

    /// The held slot becomes permanent. Already confirmed: `Ok`; no hold of a limited tenant (expired, released
    /// by a concurrent call, or never reserved): `limit_hold_missing`.
    pub(super) async fn confirm_key(
        &self,
        tenant: TenantId,
        key: &str,
        reference: &str,
    ) -> Result<(), Error> {
        // Khách không giới hạn không có sổ: không mở transaction ghi nào trên đường nóng.
        if self.snapshot(tenant).await?.unrestricted {
            return Ok(());
        }
        let id = TenantKey::new(tenant);
        let plane = self.plane();
        let transaction = plane.tenant(tenant).begin_write().await?;
        let changed = transaction
            .update::<HoldRow>()
            .set(HoldRow::STATUS, "confirmed".to_owned())
            .set(HoldRow::UPDATED_AT, Timestamp::now())
            .filter(hold_of(id, key, reference))
            .filter(HoldRow::STATUS.eq("held".to_owned()))
            .exec()
            .await?;
        if changed > 0 {
            transaction.commit().await?;
            return Ok(());
        }
        let existing =
            transaction.find::<HoldRow>().filter(hold_of(id, key, reference)).one().await?;
        transaction.rollback().await?;
        match existing {
            Some(row) if row.status == "confirmed" => Ok(()),
            // Khách không giới hạn không ghi chỗ giữ (xem `reserve_key`).
            None if self.snapshot(tenant).await?.unrestricted => Ok(()),
            _ => Err(hold_missing(key, reference)),
        }
    }

    /// Gives back a held or confirmed slot; calling again, or an unknown `reference`, is `Ok`. `only_held`:
    /// give back only a slot still `held` (the expiry job never gives back a slot just confirmed).
    pub(super) async fn release_key(
        &self,
        tenant: TenantId,
        key: &str,
        reference: &str,
        only_held: bool,
    ) -> Result<(), Error> {
        // Khách không giới hạn không có sổ (job hết hạn vẫn trả chỗ giữ cũ, để nó không bị chọn lại mãi).
        if !only_held && self.snapshot(tenant).await?.unrestricted {
            return Ok(());
        }
        let id = TenantKey::new(tenant);
        let plane = self.plane();
        let transaction = plane.tenant(tenant).begin_write().await?;
        let Some(row) = transaction
            .find::<HoldRow>()
            .for_update()
            .filter(hold_of(id, key, reference))
            .one()
            .await?
        else {
            return Ok(());
        };
        if row.status == "released" || (only_held && row.status != "held") {
            return Ok(());
        }
        let at = Timestamp::now();
        transaction
            .update::<HoldRow>()
            .set(HoldRow::STATUS, "released".to_owned())
            .set(HoldRow::UPDATED_AT, at)
            .filter(HoldRow::ID.eq(row.id))
            .exec()
            .await?;
        let changed = transaction
            .update::<UsageRow>()
            .adjust(UsageRow::USED, -row.amount, Bounds::NON_NEGATIVE)
            .set(UsageRow::UPDATED_AT, at)
            .filter(usage_of(id, key, NO_PERIOD))
            .exec()
            .await?;
        if changed == 0 {
            // Số đang dùng đã lệch (nhỏ hơn chỗ trả): lượt đối soát sau đặt lại.
            tracing::warn!(tenant_id = %tenant, limit = key, "usage below a released hold; reconcile fixes it");
            metrics::counter!("kernel_plan_usage_drift_total").increment(1);
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Adds `quantity` of a `metered` limit to the current month; a repeated `reference` is ignored. Over the
    /// month's level: the part that still fits is recorded (under `reference`), the rest refused, and
    /// `quota_exhausted` returned. A tenant with no plan records nothing.
    pub(super) async fn record_usage(
        &self,
        tenant: TenantId,
        limit: &Limit,
        quantity: i64,
        reference: &str,
    ) -> Result<(), Error> {
        if !matches!(limit.kind(), LimitKind::Metered { .. }) {
            return Err(Error::internal(format!("`{}` is not a metered limit", limit.key())));
        }
        check_input(limit.key(), quantity, reference)?;
        let entitlements = self.snapshot(tenant).await?;
        if entitlements.unrestricted {
            return Ok(());
        }
        let at = Timestamp::now();
        let period = month_start(at);
        let id = TenantKey::new(tenant);
        let plane = self.plane();
        let transaction = plane.tenant(tenant).begin_write().await?;
        let inserted = transaction
            .insert(UsageRecordRow {
                id: Uuid::now_v7(),
                tenant_id: id,
                limit_key: limit.key().to_owned(),
                period_start: period.clone(),
                quantity,
                reference: reference.to_owned(),
                recorded_at: at,
            })
            .on_conflict_do_nothing([
                UsageRecordRow::TENANT_ID.key(),
                UsageRecordRow::LIMIT_KEY.key(),
                UsageRecordRow::REFERENCE.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            return Ok(());
        }
        ensure_usage(&transaction, id, limit.key(), &period).await?;
        let ceiling = entitlements.limit(limit.key()).unwrap_or(i64::MAX);
        let changed = transaction
            .update::<UsageRow>()
            .adjust(UsageRow::USED, quantity, Bounds::new(0, ceiling))
            .set(UsageRow::UPDATED_AT, at)
            .filter(usage_of(id, limit.key(), &period))
            .exec()
            .await?;
        if changed == 0 {
            // Cả lô không vừa: tính phần còn vừa (một lô đếm request gộp nhiều request — chỉ phần vượt bị từ chối),
            // rồi báo hết lượng để chặn từ đây. Khoá dòng lượng dùng: phần còn lại đọc dưới khoá không bị lần ghi khác
            // chen vào.
            let row = transaction
                .find::<UsageRow>()
                .for_update()
                .filter(usage_of(id, limit.key(), &period))
                .one()
                .await?;
            let fits = ceiling.saturating_sub(row.map_or(0, |row| row.used)).min(quantity);
            if fits <= 0 {
                drop(transaction);
                return Err(quota_exhausted(limit.key(), seconds_to_next_month(at)));
            }
            let added = transaction
                .update::<UsageRow>()
                .adjust(UsageRow::USED, fits, Bounds::new(0, ceiling))
                .set(UsageRow::UPDATED_AT, at)
                .filter(usage_of(id, limit.key(), &period))
                .exec()
                .await?;
            if added != 1 {
                // Không cộng được (dòng vừa bị gỡ cùng khách đã đi): không ghi gì, như khi hết hẳn.
                drop(transaction);
                return Err(quota_exhausted(limit.key(), seconds_to_next_month(at)));
            }
            transaction
                .update::<UsageRecordRow>()
                .set(UsageRecordRow::QUANTITY, fits)
                .filter(UsageRecordRow::TENANT_ID.eq(id))
                .filter(UsageRecordRow::LIMIT_KEY.eq(limit.key().to_owned()))
                .filter(UsageRecordRow::REFERENCE.eq(reference.to_owned()))
                .exec()
                .await?;
            transaction.commit().await?;
            return Err(quota_exhausted(limit.key(), seconds_to_next_month(at)));
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Gives back the `held` slots past their expiry (at most [`EXPIRE_BATCH`] per run); returns how many.
    pub(super) async fn expire_holds(&self, at: Timestamp) -> Result<usize, Error> {
        let plane = self.plane();
        // Danh sách quyết việc còn phải làm: đọc bản đã commit mới nhất, không bản sao đọc có thể trễ.
        let due = plane
            .sweep_all_tenants(&UPKEEP)?
            .read_latest()
            .find::<HoldRow>()
            .filter(HoldRow::STATUS.eq("held".to_owned()))
            .filter(HoldRow::EXPIRES_AT.lt(at))
            .order_asc(HoldRow::EXPIRES_AT)
            .limit(EXPIRE_BATCH)
            .all()
            .await?;
        let mut released = 0;
        for row in &due {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            // Lỗi của một chỗ giữ chỉ ghi log: các chỗ sau, đối soát và dọn vẫn chạy trong lượt này.
            match self.release_key(tenant, &row.limit_key, &row.reference, true).await {
                Ok(()) => released += 1,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "expired limit hold not released; retried on the next run");
                }
            }
        }
        Ok(released)
    }

    /// Deletes metered records older than [`RECORDS_KEPT`] and holds given back more than [`RELEASED_KEPT`] ago;
    /// returns how many.
    pub(super) async fn prune_records(&self, at: Timestamp) -> Result<usize, Error> {
        let plane = self.plane();
        let every = plane.sweep_all_tenants(&UPKEEP)?;
        let transaction = every.begin_write().await?;
        let records = transaction
            .delete::<UsageRecordRow>()
            .filter(UsageRecordRow::RECORDED_AT.lt(at - RECORDS_KEPT))
            .exec()
            .await?;
        let holds = transaction
            .delete::<HoldRow>()
            .filter(HoldRow::STATUS.eq("released".to_owned()))
            .filter(HoldRow::UPDATED_AT.lt(at - RELEASED_KEPT))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(usize::try_from(records.saturating_add(holds)).unwrap_or(usize::MAX))
    }

    /// The `count` / `amount` limits that have a real counter: (key, has parts, counter).
    fn counted_limits(&self) -> Vec<(&'static str, bool, Arc<dyn UsageCounter>)> {
        self.catalog
            .limits()
            .filter(|found| !matches!(found.limit.kind(), LimitKind::Metered { .. }))
            .filter_map(|found| {
                let key = found.limit.key();
                self.catalog
                    .counter(key)
                    .map(|counter| (key, found.limit.parts().is_some(), counter))
            })
            .collect()
    }

    /// Tenants that may be limited: every active tenant when a default plan exists, else those with a plan
    /// assigned. The platform tenant never is.
    async fn limited_candidates(&self) -> Result<Vec<TenantId>, Error> {
        let (_, set) = self.plan_set(true).await?;
        if set.plans.is_empty() {
            return Ok(Vec::new());
        }
        let plane = self.plane();
        let ids: Vec<uuid::Uuid> = if set.default.is_some() {
            use crate::tenancy::admin::TenantRow;
            plane
                .read_latest()
                .find::<TenantRow>()
                .filter(TenantRow::STATUS.eq(TenantStatus::Active.as_str().to_owned()))
                .select((TenantRow::ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect()
        } else {
            plane
                .sweep_all_tenants(&UPKEEP)?
                .read_latest()
                .find::<TenantPlanRow>()
                .select((TenantPlanRow::TENANT_ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id.as_uuid())
                .collect()
        };
        Ok(ids
            .into_iter()
            .map(TenantId::from_uuid)
            .filter(|tenant| *tenant != crate::tenancy::DEFAULT_TENANT)
            .collect())
    }

    /// Sets the in-use amount of every counted limit of every limited tenant to the real count plus what is
    /// held. Fixes the drift of a module that deleted a record without giving its slot back, and the ledger of a
    /// tenant that was unlimited (no ledger) before getting a plan. Returns the number of rows fixed.
    pub(super) async fn reconcile(&self) -> Result<usize, Error> {
        if self.counted_limits().is_empty() {
            return Ok(0);
        }
        let mut fixed = 0;
        for tenant in self.limited_candidates().await? {
            // Lỗi của một khách (database của placement riêng hỏng, bộ đếm lỗi) chỉ ghi log: khách sau vẫn được đối soát.
            match self.reconcile_tenant(tenant).await {
                Ok(count) => fixed += count,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "usage of a tenant not reconciled; retried on the next run");
                }
            }
        }
        Ok(fixed)
    }

    /// Reconciles every counted limit of `tenant` (nothing when the tenant is unlimited); returns the rows fixed.
    ///
    /// Optimistic: the real count is taken in the tenant's database, outside any transaction, so it cannot be
    /// locked together with the ledger. The ledger of the key (used, held, confirmed) is captured BEFORE the count,
    /// then the usage row is locked and the ledger captured again: unchanged means no hold / confirm / release ran
    /// during the count, so the count matches the ledger — write; changed: skip and retry (at most
    /// [`RECONCILE_ATTEMPTS`] times, the rest waits for the next run).
    pub(crate) async fn reconcile_tenant(&self, tenant: TenantId) -> Result<usize, Error> {
        if self.snapshot(tenant).await?.unrestricted {
            return Ok(0);
        }
        let limits = self.counted_limits();
        if limits.is_empty() {
            return Ok(0);
        }
        let context = self.registry.tenant(tenant).await?;
        let mut fixed = 0;
        for (key, parts, counter) in &limits {
            for _ in 0..RECONCILE_ATTEMPTS {
                let plane = self.plane();
                let before = marks(&plane.tenant(tenant).read_latest(), tenant, key).await?;
                let mut targets = vec![((*key).to_owned(), counter.count(&context).await?)];
                if *parts {
                    // Mỗi phần đang có bản ghi, cộng mọi phần đã có trong sổ (phần không còn bản ghi thì về 0).
                    let prefix = format!("{key}.");
                    let mut keys: BTreeMap<String, i64> = counter
                        .count_parts(&context)
                        .await?
                        .into_iter()
                        .map(|(part, n)| (format!("{prefix}{part}"), n))
                        .collect();
                    for known in before.keys().filter(|known| known.starts_with(&prefix)) {
                        keys.entry(known.clone()).or_insert(0);
                    }
                    targets.extend(keys);
                }
                let mut settled = true;
                for (limit_key, real) in targets {
                    let seen = before.get(&limit_key).cloned().unwrap_or_default();
                    match self.reconcile_one(tenant, &limit_key, real, &seen).await? {
                        Reconciled::Same => {}
                        Reconciled::Fixed => fixed += 1,
                        Reconciled::Busy => settled = false,
                    }
                }
                if settled {
                    break;
                }
            }
        }
        Ok(fixed)
    }

    /// Sets the usage of `key` to `real` + what is held, if the ledger is still as `seen` (captured before the count).
    async fn reconcile_one(
        &self,
        tenant: TenantId,
        key: &str,
        real: i64,
        seen: &Mark,
    ) -> Result<Reconciled, Error> {
        // Sổ đã khớp lúc chụp: không mở transaction ghi (sổ đổi sau đó thì lượt sau đối soát).
        if seen.used == real.saturating_add(seen.held) {
            return Ok(Reconciled::Same);
        }
        let id = TenantKey::new(tenant);
        let plane = self.plane();
        let transaction = plane.tenant(tenant).begin_write().await?;
        ensure_usage(&transaction, id, key, NO_PERIOD).await?;
        // Khoá dòng lượng dùng: lần giữ / trả đang chờ cộng trừ dòng này phải đợi tới khi ghi xong (chúng cộng trừ
        // tương đối sau đó, nên vẫn đúng); chụp sổ dưới khoá là ảnh nhất quán.
        transaction
            .find::<UsageRow>()
            .for_update()
            .filter(usage_of(id, key, NO_PERIOD))
            .one()
            .await?;
        let now_mark = marks(&transaction, tenant, key).await?.remove(key).unwrap_or_default();
        if now_mark != *seen {
            return Ok(Reconciled::Busy);
        }
        let target = real.saturating_add(now_mark.held);
        if now_mark.used == target {
            return Ok(Reconciled::Same);
        }
        transaction
            .update::<UsageRow>()
            .set(UsageRow::USED, target)
            .set(UsageRow::UPDATED_AT, Timestamp::now())
            .filter(usage_of(id, key, NO_PERIOD))
            .exec()
            .await?;
        transaction.commit().await?;
        metrics::counter!("kernel_plan_usage_reconciled_total").increment(1);
        tracing::info!(tenant_id = %tenant, limit = key, from = now_mark.used, to = target, "usage reconciled");
        Ok(Reconciled::Fixed)
    }

    /// Tenants using 80% or more of a limit (`count` / `amount`, or this month's `metered`): one query for the
    /// ledger, then the entitlements of every tenant found read together (not one tenant at a time).
    pub(super) async fn tenants_near_limit(&self) -> Result<Vec<TenantId>, Error> {
        let plane = self.plane();
        let period = month_start(Timestamp::now());
        let rows = plane
            .sweep_all_tenants(&UPKEEP)?
            .read()
            .find::<UsageRow>()
            .filter(UsageRow::PERIOD_START.is_in([NO_PERIOD.to_owned(), period]))
            .filter(UsageRow::USED.gt(0))
            .all()
            .await?;
        // Tập, không `Vec::contains`: có gói mặc định thì mọi khách đều có dòng sổ (bình phương số khách).
        let tenants: Vec<TenantId> = rows
            .iter()
            .map(|row| TenantId::from_uuid(row.tenant_id.as_uuid()))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let (_, sources) = self.sources(&tenants, 0).await?;
        let limits: BTreeMap<TenantId, _> =
            sources.iter().map(|(tenant, source)| (*tenant, self.merge(source))).collect();
        let mut found = std::collections::BTreeSet::new();
        for row in rows {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            if found.contains(&tenant) {
                continue;
            }
            let max = limits.get(&tenant).and_then(|granted| granted.limit(&row.limit_key));
            if max.is_some_and(|max| i128::from(row.used) * 10 >= i128::from(max) * 8) {
                found.insert(tenant);
            }
        }
        Ok(found.into_iter().collect())
    }

    /// In-use amount of `key` in `period` (the latest committed figure).
    async fn used(&self, tenant: TenantId, key: &str, period: &str) -> Result<i64, Error> {
        let plane = self.plane();
        let found = plane
            .tenant(tenant)
            .read_latest()
            .find::<UsageRow>()
            .filter(usage_of(TenantKey::new(tenant), key, period))
            .one()
            .await?;
        Ok(found.map_or(0, |row| row.used))
    }

    /// In-use amount of every limit of `tenant` (a `metered` limit: the month holding `at`).
    pub(super) async fn usage(&self, tenant: TenantId, at: Timestamp) -> Result<Usage, Error> {
        Ok(self.usages(&[tenant], at).await?.remove(&tenant).unwrap_or_default())
    }

    /// [`usage`](Self::usage) of each of `tenants`, by tenant (a tenant with no ledger is absent). One tenant:
    /// through its own handle; several: one query over every tenant, filtered by the list.
    pub(super) async fn usages(
        &self,
        tenants: &[TenantId],
        at: Timestamp,
    ) -> Result<BTreeMap<TenantId, Usage>, Error> {
        let plane = self.plane();
        let periods = [NO_PERIOD.to_owned(), month_start(at)];
        let rows = match tenants {
            [] => Vec::new(),
            [one] => {
                plane
                    .tenant(*one)
                    .read()
                    .find::<UsageRow>()
                    .filter(UsageRow::PERIOD_START.is_in(periods))
                    .all()
                    .await?
            }
            many => {
                let every = plane.sweep_all_tenants(&UPKEEP)?;
                let mut rows = Vec::new();
                for chunk in many.chunks(super::IN_CHUNK) {
                    rows.extend(
                        every
                            .read()
                            .find::<UsageRow>()
                            .filter(
                                UsageRow::TENANT_ID
                                    .is_in(chunk.iter().map(|tenant| TenantKey::new(*tenant))),
                            )
                            .filter(UsageRow::PERIOD_START.is_in(periods.clone()))
                            .all()
                            .await?,
                    );
                }
                rows
            }
        };
        let mut found: BTreeMap<TenantId, Usage> = BTreeMap::new();
        for row in rows {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            found.entry(tenant).or_default().insert(row.limit_key, row.used);
        }
        Ok(found)
    }
}

/// Result of reconciling one key.
enum Reconciled {
    Same,
    Fixed,
    /// The ledger changed during the count: nothing written.
    Busy,
}

/// Picture of the ledger of one key: used, held (total and how many holds), how many confirmed. Every hold /
/// release changes `used` or `held`; every confirm changes `confirmed` — an unchanged picture means nothing ran
/// in between.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Mark {
    used: i64,
    held: i64,
    held_count: i64,
    confirmed: i64,
}

/// Picture of the ledger of `key` and of every part `key.<part>` of `tenant` (amounts without a period).
async fn marks<H: Handle<Access = InTenant>>(
    connection: &H,
    tenant: TenantId,
    key: &str,
) -> Result<BTreeMap<String, Mark>, Error> {
    let id = TenantKey::new(tenant);
    let prefix = format!("{key}.");
    let ours = |found: &str| found == key || found.starts_with(&prefix);
    let mut found: BTreeMap<String, Mark> = BTreeMap::new();
    let used: Vec<(String, i64)> = connection
        .find::<UsageRow>()
        .filter(UsageRow::TENANT_ID.eq(id))
        .filter(UsageRow::PERIOD_START.eq(NO_PERIOD.to_owned()))
        .select((UsageRow::LIMIT_KEY, UsageRow::USED))
        .all()
        .await?;
    for (limit_key, value) in used.into_iter().filter(|(limit_key, _)| ours(limit_key)) {
        found.entry(limit_key).or_default().used = value;
    }
    // Chỗ đang giữ ít (có hạn, job trả khi quá hạn): đọc từng chỗ, cộng ở đây.
    let held: Vec<(String, i64)> = connection
        .find::<HoldRow>()
        .filter(HoldRow::TENANT_ID.eq(id))
        .filter(HoldRow::STATUS.eq("held".to_owned()))
        .select((HoldRow::LIMIT_KEY, HoldRow::AMOUNT))
        .all()
        .await?;
    for (limit_key, amount) in held.into_iter().filter(|(limit_key, _)| ours(limit_key)) {
        let mark = found.entry(limit_key).or_default();
        mark.held = mark.held.saturating_add(amount);
        mark.held_count += 1;
    }
    let confirmed: Vec<(String, i64)> = connection
        .find::<HoldRow>()
        .filter(HoldRow::TENANT_ID.eq(id))
        .filter(HoldRow::STATUS.eq("confirmed".to_owned()))
        .select((HoldRow::LIMIT_KEY, count()))
        .group_by(HoldRow::LIMIT_KEY)
        .all()
        .await?;
    for (limit_key, count) in confirmed.into_iter().filter(|(limit_key, _)| ours(limit_key)) {
        found.entry(limit_key).or_default().confirmed = count;
    }
    Ok(found)
}

/// Usage row `key` / `period` of `tenant`.
fn usage_of(tenant: TenantKey, key: &str, period: &str) -> Cond<UsageRow> {
    Cond::all()
        .with(UsageRow::TENANT_ID.eq(tenant))
        .with(UsageRow::LIMIT_KEY.eq(key.to_owned()))
        .with(UsageRow::PERIOD_START.eq(period.to_owned()))
}

/// Hold `reference` of limit `key` of `tenant`.
fn hold_of(tenant: TenantKey, key: &str, reference: &str) -> Cond<HoldRow> {
    Cond::all()
        .with(HoldRow::TENANT_ID.eq(tenant))
        .with(HoldRow::LIMIT_KEY.eq(key.to_owned()))
        .with(HoldRow::REFERENCE.eq(reference.to_owned()))
}

/// Makes sure the usage row exists (inserted with 0, kept when there) — `ON CONFLICT DO NOTHING` on both databases.
async fn ensure_usage(
    transaction: &TenantTx,
    tenant: TenantKey,
    key: &str,
    period: &str,
) -> Result<(), Error> {
    transaction
        .insert(UsageRow {
            id: Uuid::now_v7(),
            tenant_id: tenant,
            limit_key: key.to_owned(),
            period_start: period.to_owned(),
            used: 0,
            updated_at: Timestamp::now(),
        })
        .on_conflict_do_nothing([
            UsageRow::TENANT_ID.key(),
            UsageRow::LIMIT_KEY.key(),
            UsageRow::PERIOD_START.key(),
        ])
        .exec()
        .await?;
    Ok(())
}
