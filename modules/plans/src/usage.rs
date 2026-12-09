//! Hạn mức (bước 35 phần D): giữ chỗ / xác nhận / trả lại nguyên tử, ghi lượng dùng theo kỳ.
//!
//! Giữ chỗ là một transaction ghi trên mặt điều khiển: thêm dòng `plans_reservation` (`held`, có
//! hạn), bảo đảm có dòng `plans_usage`, rồi cộng `used` bằng `Update::adjust` với trần là hạn mức —
//! điều kiện nằm ở `WHERE`, không "đọc, kiểm, ghi", nên N request cùng lúc không vượt được
//! hạn mức. `max` đọc từ quyền dùng (có thể từ bộ nhớ đệm); phần nguyên tử ở `adjust`.

use autoxide_kernel::time::Timestamp;
use std::collections::BTreeMap;

use autoxide_kernel::db::{
    Bounds, Cond, Handle, InTenant, Queries as _, TenantKey, TenantTx, count, is_unique_violation,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Limit, LimitKind, UsageCounter, limit_exceeded, quota_exhausted, reference_reused,
};
use uuid::Uuid;

use crate::entity::{reservation, usage, usage_record};
use crate::service::{PlansService, key as tenant_key, now};

/// `period_start` của hạn mức `count` / `amount` (không có kỳ).
pub(crate) const NO_PERIOD: &str = "0000-00-00";

/// Ngày đầu tháng (UTC) chứa `at`, dạng `YYYY-MM-DD`.
pub(crate) fn month_start(at: Timestamp) -> String {
    at.date_utc().first_of_month().to_string()
}

/// Số giây từ `at` tới đầu tháng sau (UTC), ít nhất 1.
pub(crate) fn seconds_to_next_month(at: Timestamp) -> u64 {
    let next =
        at.date_utc().first_of_month().checked_add_months(1).map(|first| first.start_of_day_utc());
    next.map_or(1, |next| u64::try_from((next - at).as_secs()).unwrap_or(1).max(1))
}

/// Lượng đang dùng của một khách: `limit_key` → `used` (kỳ hiện tại cho hạn mức `metered`).
pub(crate) type Usage = BTreeMap<String, i64>;

impl PlansService {
    /// Xem [`Entitlements::reserve`](autoxide_kernel::unstable::entitlement::Entitlements::reserve).
    pub(crate) async fn reserve(
        &self,
        tenant: TenantId,
        limit: &Limit,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        self.reserve_key(tenant, limit.key(), false, amount, reference).await
    }

    /// Xem [`Entitlements::reserve_part`](autoxide_kernel::unstable::entitlement::Entitlements::reserve_part).
    pub(crate) async fn reserve_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        self.reserve_key(tenant, &limit.part_key(part), true, amount, reference).await
    }

    /// Giữ chỗ theo khoá hạn mức `key`; `part`: khoá mức riêng của một phần — vắng mặt trong gói là
    /// không giới hạn riêng (vẫn ghi lượng dùng, để đặt mức sau thì số đã đúng).
    async fn reserve_key(
        &self,
        tenant: TenantId,
        key: &str,
        part: bool,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        if amount <= 0 || reference.is_empty() || reference.len() > 200 {
            return Err(Error::internal(format!(
                "reserve `{}` needs an amount above 0 and a reference of 1 to 200 bytes",
                key
            )));
        }
        let entitlements = self.snapshot(tenant).await?;
        // Khách không giới hạn: không cần sổ (đối soát đếm lại khi khách vào gói).
        if entitlements.unrestricted {
            return Ok(());
        }
        let max = if part { entitlements.part_limit(key) } else { entitlements.limit(key) };
        let at = now();
        let id = tenant_key(tenant);
        // Giữ chỗ, xác nhận, trả lại, ghi lượng dùng, đối soát một khách: handle của chính khách trên database điều khiển
        // (lọc khách tự động; đường nóng không đếm là quét mọi khách).
        let db = self.control.tenant(tenant);
        let transaction = db.begin_write().await?;
        let held = transaction
            .insert(reservation::Model {
                id: Uuid::now_v7(),
                tenant_id: id,
                limit_key: key.to_owned(),
                reference: reference.to_owned(),
                amount,
                status: "held".to_owned(),
                expires_at: at + self.hold,
                created_at: at,
                updated_at: at,
            })
            .exec()
            .await;
        if let Err(error) = held {
            if !is_unique_violation(&error) {
                return Err(error);
            }
            // Gọi lại cùng `reference`: cùng lượng và còn giữ → không giữ thêm. Transaction hỏng sau lỗi (Postgres):
            // bỏ, đọc lại qua đường ghi trong transaction ngắn mới.
            drop(transaction);
            let transaction = db.begin_write().await?;
            let existing = transaction
                .find::<reservation::Model>()
                .filter(hold_of(id, key, reference))
                .one()
                .await?;
            return match existing {
                Some(row) if row.amount == amount && row.status != "released" => Ok(()),
                Some(row) if row.status == "released" => {
                    // Đã trả lại rồi giữ lại cùng `reference` (vd khôi phục bản ghi): giữ như mới.
                    transaction
                        .delete::<reservation::Model>()
                        .filter(reservation::Model::ID.eq(row.id))
                        .filter(reservation::Model::TENANT_ID.eq(id))
                        .exec()
                        .await?;
                    transaction.commit().await?;
                    Box::pin(self.reserve_key(tenant, key, part, amount, reference)).await
                }
                _ => Err(reference_reused(reference, key)),
            };
        }
        ensure_usage(&transaction, id, key, NO_PERIOD).await?;
        let ceiling = max.unwrap_or(i64::MAX);
        let changed = transaction
            .update::<usage::Model>()
            .adjust(usage::Model::USED, amount, Bounds::new(0, ceiling))
            .filter(usage_filter(id, key, NO_PERIOD))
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

    /// Chỗ đã giữ thành vĩnh viễn. Đã xác nhận rồi thì `Ok`; không có chỗ giữ của khách đang bị
    /// giới hạn (hết hạn, bị lượt đồng thời trả, hay quên `reserve`) là `limit_hold_missing`
    /// (`entitlement::hold_missing`): bên gọi bắt đúng mã đó để làm lại.
    pub(crate) async fn confirm(
        &self,
        tenant: TenantId,
        limit: &Limit,
        reference: &str,
    ) -> Result<(), Error> {
        self.confirm_key(tenant, limit.key(), reference).await
    }

    /// Xem [`Entitlements::confirm_part`](autoxide_kernel::unstable::entitlement::Entitlements::confirm_part).
    pub(crate) async fn confirm_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.confirm_key(tenant, &limit.part_key(part), reference).await
    }

    async fn confirm_key(&self, tenant: TenantId, key: &str, reference: &str) -> Result<(), Error> {
        let at = now();
        let id = tenant_key(tenant);
        // Một transaction ghi ngắn (trước đây hai câu autocommit): đổi `held` → `confirmed` có điều kiện trong câu
        // `UPDATE`; không đổi được thì đọc lại chỗ giữ trong cùng transaction.
        let transaction = self.control.tenant(tenant).begin_write().await?;
        let changed = transaction
            .update::<reservation::Model>()
            .set(reservation::Model::STATUS, "confirmed".to_owned())
            .set(reservation::Model::UPDATED_AT, at)
            .filter(hold_of(id, key, reference))
            .filter(reservation::Model::STATUS.eq("held".to_owned()))
            .exec()
            .await?;
        if changed > 0 {
            transaction.commit().await?;
            return Ok(());
        }
        let existing = transaction
            .find::<reservation::Model>()
            .filter(hold_of(id, key, reference))
            .one()
            .await?;
        transaction.rollback().await?;
        match existing {
            Some(row) if row.status == "confirmed" => Ok(()),
            // Khách không giới hạn không ghi chỗ giữ (xem `reserve`).
            None if self.snapshot(tenant).await?.unrestricted => Ok(()),
            _ => Err(autoxide_kernel::unstable::entitlement::hold_missing(key, reference)),
        }
    }

    /// Trả lại chỗ đã giữ hay đã xác nhận; gọi lại hay `reference` lạ đều `Ok`.
    pub(crate) async fn release(
        &self,
        tenant: TenantId,
        limit: &Limit,
        reference: &str,
    ) -> Result<(), Error> {
        self.release_key(tenant, limit.key(), reference, false).await
    }

    /// Xem [`Entitlements::release_part`](autoxide_kernel::unstable::entitlement::Entitlements::release_part).
    pub(crate) async fn release_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.release_key(tenant, &limit.part_key(part), reference, false).await
    }

    /// Như [`release`](Self::release) theo khoá hạn mức; `only_held`: chỉ trả chỗ còn `held` (job
    /// hết hạn giữ không trả nhầm chỗ vừa được xác nhận).
    async fn release_key(
        &self,
        tenant: TenantId,
        key: &str,
        reference: &str,
        only_held: bool,
    ) -> Result<(), Error> {
        let id = tenant_key(tenant);
        let transaction = self.control.tenant(tenant).begin_write().await?;
        let Some(row) = transaction
            .find::<reservation::Model>()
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
        let amount = row.amount;
        transaction
            .update::<reservation::Model>()
            .set(reservation::Model::STATUS, "released".to_owned())
            .set(reservation::Model::UPDATED_AT, now())
            .filter(reservation::Model::ID.eq(row.id))
            .filter(reservation::Model::TENANT_ID.eq(id))
            .exec()
            .await?;
        let changed = transaction
            .update::<usage::Model>()
            .adjust(usage::Model::USED, -amount, Bounds::NON_NEGATIVE)
            .filter(usage_filter(id, key, NO_PERIOD))
            .exec()
            .await?;
        if changed == 0 {
            // Số đang dùng đã lệch (nhỏ hơn chỗ trả): job đối soát đặt lại.
            tracing::warn!(tenant_id = %tenant, limit = key, "usage below a released hold; reconcile will fix it");
            metrics::counter!("plans_usage_drift_total").increment(1);
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Ghi lượng dùng `quantity` của hạn mức `metered` vào kỳ hiện tại; trùng `reference` thì bỏ
    /// qua. Vượt mức của kỳ → `quota_exhausted` (không ghi).
    pub(crate) async fn record_usage(
        &self,
        tenant: TenantId,
        limit: &Limit,
        quantity: i64,
        reference: &str,
    ) -> Result<(), Error> {
        // `reference` chống ghi trùng: rỗng thì mọi lượng dùng sau lần đầu bị coi là trùng (mất im lặng); dài quá cột
        // (200) thì Postgres lỗi còn SQLite nhận — kiểm như `reserve_key`.
        if !matches!(limit.kind(), LimitKind::Metered { .. })
            || quantity <= 0
            || reference.is_empty()
            || reference.len() > 200
        {
            return Err(Error::internal(format!(
                "record_usage `{}` needs a metered limit, a quantity above 0 and a reference of 1 to 200 bytes",
                limit.key()
            )));
        }
        let entitlements = self.snapshot(tenant).await?;
        let at = now();
        let period = month_start(at);
        let id = tenant_key(tenant);
        let transaction = self.control.tenant(tenant).begin_write().await?;
        let inserted = transaction
            .insert(usage_record::Model {
                id: Uuid::now_v7(),
                tenant_id: id,
                limit_key: limit.key().to_owned(),
                period_start: period.clone(),
                quantity,
                reference: reference.to_owned(),
                recorded_at: at,
            })
            .on_conflict_do_nothing([
                usage_record::Model::TENANT_ID.key(),
                usage_record::Model::LIMIT_KEY.key(),
                usage_record::Model::REFERENCE.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            return Ok(());
        }
        ensure_usage(&transaction, id, limit.key(), &period).await?;
        let ceiling = entitlements.limit(limit.key()).unwrap_or(i64::MAX);
        let changed = transaction
            .update::<usage::Model>()
            .adjust(usage::Model::USED, quantity, Bounds::new(0, ceiling))
            .filter(usage_filter(id, limit.key(), &period))
            .exec()
            .await?;
        if changed == 0 {
            drop(transaction);
            return Err(quota_exhausted(limit.key(), seconds_to_next_month(at)));
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Trả các chỗ `held` đã quá hạn (tiến trình giữ chỗ chết, hay module quên xác nhận), tối đa
    /// `batch` chỗ một lượt. Trả số chỗ đã trả.
    pub(crate) async fn expire_holds(&self, at: Timestamp, batch: u64) -> Result<usize, Error> {
        // Danh sách quyết việc còn phải làm: đọc bản đã commit mới nhất, không bản sao đọc có thể trễ.
        let due = self
            .every(&crate::cross_tenant::EXPIRE_HOLDS)?
            .read_latest()
            .find::<reservation::Model>()
            .filter(reservation::Model::STATUS.eq("held".to_owned()))
            .filter(reservation::Model::EXPIRES_AT.lt(at))
            .order_asc(reservation::Model::EXPIRES_AT)
            .limit(batch)
            .all()
            .await?;
        for row in &due {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            self.release_key(tenant, &row.limit_key, &row.reference, true).await?;
        }
        if !due.is_empty() {
            tracing::info!(released = due.len(), "expired limit holds released");
        }
        Ok(due.len())
    }

    /// Đặt lại số đang dùng của mọi hạn mức `count` / `amount` có bộ đếm thật, cho mọi khách có thuê
    /// bao: `used` = số đếm thật + Σ chỗ `held`. Sửa lệch do module xoá bản ghi mà quên trả chỗ, hay
    /// do khách vào gói khi đã có dữ liệu. Trả số dòng đã sửa.
    ///
    /// Đối soát lạc quan: số thật đếm ở database của khách,
    /// ngoài transaction, nên không khoá được cùng sổ. Chụp sổ của khách (lượng dùng, chỗ giữ, số chỗ
    /// đã xác nhận) TRƯỚC khi đếm, rồi khoá dòng lượng dùng và chụp lại: sổ không đổi thì không có lần
    /// giữ / xác nhận / trả nào chen giữa lúc đếm, số đếm khớp với sổ — ghi; sổ đổi thì bỏ lượt, thử
    /// lại (tối đa [`RECONCILE_ATTEMPTS`] lần, còn lại để lượt sau). Trước đây ghi tuyệt đối
    /// `used = đích` sau khi đếm: lần giữ / trả chen giữa bị ghi đè, khách vượt hạn mức (cả hai DB).
    pub(crate) async fn reconcile(&self, _at: Timestamp) -> Result<usize, Error> {
        let catalog = self.entitlements.catalog();
        // (khoá, có chia phần, bộ đếm) của mỗi hạn mức đếm được.
        let limits: Vec<(&'static str, bool, std::sync::Arc<dyn UsageCounter>)> = catalog
            .limits()
            .filter(|found| !matches!(found.limit.kind(), LimitKind::Metered { .. }))
            .filter_map(|found| {
                let key = found.limit.key();
                catalog.counter(key).map(|counter| (key, found.limit.parts().is_some(), counter))
            })
            .collect();
        if limits.is_empty() {
            return Ok(0);
        }
        let every = self.every(&crate::cross_tenant::RECONCILE_USAGE)?;
        // Danh sách quyết việc còn phải làm: đọc bản đã commit mới nhất, không bản sao đọc có thể trễ.
        let tenants = every
            .read_latest()
            .find::<crate::entity::subscription::Model>()
            .filter(crate::entity::subscription::Model::STATUS.ne("deleted".to_owned()))
            .all()
            .await?;
        let mut fixed = 0;
        for row in tenants {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            // Khách không còn (đã xoá ở sổ khách): bỏ qua.
            let Ok(context) = self.open(tenant, &crate::cross_tenant::RECONCILE_USAGE).await else {
                continue;
            };
            // Lỗi của một khách (database của placement riêng hỏng, bộ đếm lỗi) chỉ ghi log: khách sau vẫn được đối
            // soát, và báo "gần chạm hạn mức" sau đối soát vẫn chạy.
            match self.reconcile_tenant(tenant, &context, &limits).await {
                Ok(count) => fixed += count,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "usage of a tenant not reconciled; retried on the next run");
                }
            }
        }
        Ok(fixed)
    }

    /// Đối soát mọi hạn mức `limits` của khách `tenant`; trả số dòng sổ đã sửa.
    async fn reconcile_tenant(
        &self,
        tenant: TenantId,
        context: &autoxide_kernel::tenancy::TenantContext,
        limits: &[(&'static str, bool, std::sync::Arc<dyn UsageCounter>)],
    ) -> Result<usize, Error> {
        let mut fixed = 0;
        for (key, parts, counter) in limits {
            for _ in 0..RECONCILE_ATTEMPTS {
                // Bản commit mới nhất (`read_latest()`); `reconcile_one` đọc lại dưới khoá.
                let before = marks(&self.control.tenant(tenant).read_latest(), tenant, key).await?;
                let mut targets = vec![((*key).to_owned(), counter.count(context).await?)];
                if *parts {
                    // Mỗi phần đang có bản ghi, cộng mọi phần đã có trong sổ (phần không còn bản
                    // ghi nào thì về 0).
                    let real = counter.count_parts(context).await?;
                    let prefix = format!("{key}.");
                    let mut keys: BTreeMap<String, i64> =
                        real.into_iter().map(|(part, n)| (format!("{prefix}{part}"), n)).collect();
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

    /// Đặt lượng dùng của `key` = `real` + chỗ đang giữ, nếu sổ vẫn như `seen` (chụp trước khi đếm).
    async fn reconcile_one(
        &self,
        tenant: TenantId,
        key: &str,
        real: i64,
        seen: &Mark,
    ) -> Result<Reconciled, Error> {
        let id = tenant_key(tenant);
        let transaction = self.control.tenant(tenant).begin_write().await?;
        ensure_usage(&transaction, id, key, NO_PERIOD).await?;
        // Khoá dòng lượng dùng: lần giữ / trả đang chờ cộng trừ dòng này phải đợi tới khi ghi xong
        // (chúng cộng trừ tương đối sau đó, nên vẫn đúng); chụp sổ dưới khoá là ảnh nhất quán.
        transaction
            .find::<usage::Model>()
            .for_update()
            .filter(usage_filter(id, key, NO_PERIOD))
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
            .update::<usage::Model>()
            .set(usage::Model::USED, target)
            .set(usage::Model::UPDATED_AT, now())
            .filter(usage_filter(id, key, NO_PERIOD))
            .exec()
            .await?;
        transaction.commit().await?;
        metrics::counter!("plans_usage_reconciled_total").increment(1);
        tracing::info!(tenant_id = %tenant, limit = key, from = now_mark.used, to = target, "usage reconciled");
        Ok(Reconciled::Fixed)
    }

    /// Khách có thuê bao ở trạng thái `status`.
    pub(crate) async fn tenants_with_status(&self, status: &str) -> Result<Vec<TenantId>, Error> {
        use crate::entity::subscription;
        let ids: Vec<(TenantKey,)> = self
            .every(&crate::cross_tenant::TENANT_LIST)?
            .read()
            .find::<subscription::Model>()
            .filter(subscription::Model::STATUS.eq(status.to_owned()))
            .select((subscription::Model::TENANT_ID,))
            .all()
            .await?;
        Ok(ids.into_iter().map(|(id,)| TenantId::from_uuid(id.as_uuid())).collect())
    }

    /// Khách đã dùng từ 80% một hạn mức (đếm hay lượng) trở lên; quét mọi khách vì lý do `reason`.
    pub(crate) async fn tenants_near_limit(
        &self,
        reason: &autoxide_kernel::tenancy::CrossTenant,
    ) -> Result<Vec<TenantId>, Error> {
        // Quyết khách nào được báo (ngay sau lượt đối soát vừa sửa bộ đếm): đọc bản đã commit mới nhất.
        let rows = self
            .every(reason)?
            .read_latest()
            .find::<usage::Model>()
            .filter(usage::Model::PERIOD_START.eq(NO_PERIOD.to_owned()))
            .filter(usage::Model::USED.gt(0))
            .all()
            .await?;
        let mut found = Vec::new();
        for row in rows {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            if found.contains(&tenant) {
                continue;
            }
            // Khoá của một phần (`<hạn mức>.<phần>`) vắng trong gói là không giới hạn riêng (`part_limit`), không phải
            // mức 0 (`limit` trả 0 cho khoá vắng).
            let rights = self.snapshot(tenant).await?;
            let declared = self
                .entitlements
                .catalog()
                .limit(&row.limit_key)
                .is_some_and(|found| found.limit.key() == row.limit_key);
            let max = if declared {
                rights.limit(&row.limit_key)
            } else {
                rights.part_limit(&row.limit_key)
            };
            if max.is_some_and(|max| i128::from(row.used) * 10 >= i128::from(max) * 8) {
                found.push(tenant);
            }
        }
        Ok(found)
    }

    /// Lượng đang dùng của hạn mức `key` ở kỳ `period`.
    async fn used(&self, tenant: TenantId, key: &str, period: &str) -> Result<i64, Error> {
        // Bản commit mới nhất (`read_latest()`): số vừa ghi, read replica có thể chưa thấy.
        let found = self
            .control
            .tenant(tenant)
            .read_latest()
            .find::<usage::Model>()
            .filter(usage_filter(tenant_key(tenant), key, period))
            .one()
            .await?;
        Ok(found.map_or(0, |row| row.used))
    }

    /// Lượng đang dùng của mọi hạn mức của khách `tenant` (hạn mức `metered`: kỳ chứa `at`).
    pub(crate) async fn usage(&self, tenant: TenantId, at: Timestamp) -> Result<Usage, Error> {
        let period = month_start(at);
        let rows = self
            .control
            .tenant(tenant)
            .read()
            .find::<usage::Model>()
            .filter(usage::Model::TENANT_ID.eq(tenant_key(tenant)))
            .filter(usage::Model::PERIOD_START.is_in([NO_PERIOD.to_owned(), period]))
            .all()
            .await?;
        Ok(rows.into_iter().map(|row| (row.limit_key, row.used)).collect())
    }
}

impl PlansService {
    /// Như [`usage`](Self::usage) cho nhiều khách một lần (một câu).
    pub(crate) async fn usage_of_many(
        &self,
        tenants: &[TenantId],
        at: Timestamp,
    ) -> Result<BTreeMap<TenantId, Usage>, Error> {
        let mut found: BTreeMap<TenantId, Usage> = BTreeMap::new();
        if tenants.is_empty() {
            return Ok(found);
        }
        let rows = self
            .every(&crate::cross_tenant::TENANT_LIST)?
            .read()
            .find::<usage::Model>()
            .filter(usage::Model::TENANT_ID.is_in(tenants.iter().map(|id| tenant_key(*id))))
            .filter(usage::Model::PERIOD_START.is_in([NO_PERIOD.to_owned(), month_start(at)]))
            .all()
            .await?;
        for row in rows {
            found
                .entry(TenantId::from_uuid(row.tenant_id.as_uuid()))
                .or_default()
                .insert(row.limit_key, row.used);
        }
        Ok(found)
    }
}

/// Số lần thử đối soát một hạn mức trong một lượt khi sổ cứ đổi trong lúc đếm.
const RECONCILE_ATTEMPTS: usize = 3;

/// Kết quả đối soát một khoá.
enum Reconciled {
    Same,
    Fixed,
    /// Sổ đổi trong lúc đếm: không ghi.
    Busy,
}

/// Ảnh sổ của một khoá hạn mức: lượng dùng, chỗ đang giữ (tổng và số chỗ), số chỗ đã xác nhận. Mọi
/// lần giữ / trả đổi `used` hay `held`; mọi lần xác nhận đổi `confirmed` — ảnh không đổi nghĩa là
/// không có lần nào chen vào.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Mark {
    used: i64,
    held: i64,
    held_count: i64,
    confirmed: i64,
}

/// Ảnh sổ của khoá `key` và mọi phần `key.<phần>` của khách `tenant` (lượng dùng không theo kỳ).
async fn marks<H: Handle<Access = InTenant>>(
    connection: &H,
    tenant: TenantId,
    key: &str,
) -> Result<BTreeMap<String, Mark>, Error> {
    let id = tenant_key(tenant);
    let prefix = format!("{key}.");
    let ours = |found: &str| found == key || found.starts_with(&prefix);
    let mut found: BTreeMap<String, Mark> = BTreeMap::new();
    let used: Vec<(String, i64)> = connection
        .find::<usage::Model>()
        .filter(usage::Model::TENANT_ID.eq(id))
        .filter(usage::Model::PERIOD_START.eq(NO_PERIOD.to_owned()))
        .select((usage::Model::LIMIT_KEY, usage::Model::USED))
        .all()
        .await?;
    for (limit_key, value) in used.into_iter().filter(|(limit_key, _)| ours(limit_key)) {
        found.entry(limit_key).or_default().used = value;
    }
    // Chỗ đang giữ ít (có hạn, job trả khi quá hạn): đọc từng chỗ, cộng ở đây.
    let held: Vec<(String, i64)> = connection
        .find::<reservation::Model>()
        .filter(reservation::Model::TENANT_ID.eq(id))
        .filter(reservation::Model::STATUS.eq("held".to_owned()))
        .select((reservation::Model::LIMIT_KEY, reservation::Model::AMOUNT))
        .all()
        .await?;
    for (limit_key, amount) in held.into_iter().filter(|(limit_key, _)| ours(limit_key)) {
        let mark = found.entry(limit_key).or_default();
        mark.held = mark.held.saturating_add(amount);
        mark.held_count += 1;
    }
    let confirmed: Vec<(String, i64)> = connection
        .find::<reservation::Model>()
        .filter(reservation::Model::TENANT_ID.eq(id))
        .filter(reservation::Model::STATUS.eq("confirmed".to_owned()))
        .select((reservation::Model::LIMIT_KEY, count()))
        .group_by(reservation::Model::LIMIT_KEY)
        .all()
        .await?;
    for (limit_key, count) in confirmed.into_iter().filter(|(limit_key, _)| ours(limit_key)) {
        found.entry(limit_key).or_default().confirmed = count;
    }
    Ok(found)
}

/// Dòng lượng dùng `key` / `period` của khách `tenant` (AND cả ba điều kiện).
fn usage_filter(tenant: TenantKey, key: &str, period: &str) -> Cond<usage::Model> {
    Cond::all()
        .with(usage::Model::TENANT_ID.eq(tenant))
        .with(usage::Model::LIMIT_KEY.eq(key.to_owned()))
        .with(usage::Model::PERIOD_START.eq(period.to_owned()))
}

/// Chỗ giữ `reference` của hạn mức `key` của khách `tenant` (AND cả ba điều kiện).
fn hold_of(tenant: TenantKey, key: &str, reference: &str) -> Cond<reservation::Model> {
    Cond::all()
        .with(reservation::Model::TENANT_ID.eq(tenant))
        .with(reservation::Model::LIMIT_KEY.eq(key.to_owned()))
        .with(reservation::Model::REFERENCE.eq(reference.to_owned()))
}

/// Bảo đảm có dòng `plans_usage` (chèn với 0, đã có thì thôi) — cả hai database có `ON CONFLICT
/// DO NOTHING`.
async fn ensure_usage(
    transaction: &TenantTx,
    tenant: TenantKey,
    key: &str,
    period: &str,
) -> Result<(), Error> {
    transaction
        .insert(usage::Model {
            tenant_id: tenant,
            limit_key: key.to_owned(),
            period_start: period.to_owned(),
            used: 0,
            updated_at: now(),
        })
        .on_conflict_do_nothing([
            usage::Model::TENANT_ID.key(),
            usage::Model::LIMIT_KEY.key(),
            usage::Model::PERIOD_START.key(),
        ])
        .exec()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ky_thang_va_giay_toi_ky_sau() {
        let at = Timestamp::from_utc(2026, 1, 31, 23, 59, 0).unwrap();
        assert_eq!(month_start(at), "2026-01-01");
        assert_eq!(seconds_to_next_month(at), 60);
        let end = Timestamp::from_utc(2026, 12, 15, 0, 0, 0).unwrap();
        assert_eq!(month_start(end), "2026-12-01");
        assert_eq!(seconds_to_next_month(end), 17 * 86_400);
    }
}
