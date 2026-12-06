//! Quyền riêng tư và hạn lưu:
//!
//! - job `analytics.cleanup` (mỗi ngày): xoá sự kiện thô quá `AUTOXIDE_ANALYTICS_RAW_RETENTION_DAYS`,
//!   số gộp quá `AUTOXIDE_ANALYTICS_RETENTION_DAYS`, khoá của các ngày đã qua (từ đó khoá phiên cũ
//!   không tính lại được), dấu "đã gộp" của ngày không còn sự kiện thô, bộ đếm tần suất cũ;
//! - rút đồng ý `analytics.personal` (event `compliance.consent_withdrawn`): gỡ `user_id` khỏi sự
//!   kiện của mọi người không còn đồng ý (số gộp không chứa người nên giữ nguyên);
//! - xoá tài khoản (`auth.user_deleted`): gỡ `user_id` của người đó;
//! - xuất dữ liệu cá nhân: sự kiện còn gắn với người đó.
//!
//! Mọi việc chạy lại bao nhiêu lần cũng ra cùng kết quả (bên nhận event chịu được nhận lại).

use std::sync::Arc;

use autoxide_compliance::api::ConsentSubject;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{AllTenants, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::throttle::Throttle;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{DailyRow, DayKeyRow, EventRow, FunnelDailyRow, RollupRow};
use crate::service::{AnalyticsService, PERSONAL_PURPOSE, day_of, now, personal_key};

pub(crate) const CLEANUP: &str = "analytics.cleanup";

/// Đã dọn những gì.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cleaned {
    pub events: u64,
    pub daily: u64,
    pub keys: u64,
}

pub(crate) struct Cleanup(pub Arc<AnalyticsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.all_tenants("analytics cleanup: retention applies to the whole installation");
        self.0.cleanup(&job.database, all, now()).await.map(|_| ())
    }
}

/// Job dọn theo hạn khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng việc với
/// lúc bật, chỉ cần cấu hình — dữ liệu quá hạn lưu không được giữ chỉ vì module tắt.
pub(crate) struct DormantCleanup(pub crate::config::AnalyticsConfig);

#[autoxide_kernel::async_trait]
impl JobHandler for DormantCleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.all_tenants(
            "analytics cleanup (module turned off): retention applies to the whole installation",
        );
        cleanup(&self.0, &job.database, all, now()).await.map(|_| ())
    }
}

impl AnalyticsService {
    /// Dọn `database` theo hạn lưu, coi `now` là bây giờ (test truyền thời điểm tương lai).
    pub(crate) async fn cleanup(
        &self,
        database: &Database,
        all: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Cleaned, Error> {
        cleanup(&self.config, database, all, now).await
    }
}

/// Dọn `database` theo hạn lưu của `config`. Hạn lưu là của cả bản cài, nên quét cả database (index có `tenant_id`
/// đứng đầu vẫn dùng được cho điều kiện ngày). Dùng chung cho module bật (service) và tắt ([`DormantCleanup`]).
async fn cleanup(
    config: &crate::config::AnalyticsConfig,
    database: &Database,
    all: AllTenants<'_>,
    now: Timestamp,
) -> Result<Cleaned, Error> {
    {
        let raw_before = now - Duration::from_hours(24 * (i64::from(config.raw_retention_days)));
        let kept_before =
            day_of(now - Duration::from_hours(24 * (i64::from(config.retention_days))));
        let today = day_of(now);
        // Handle mọi khách (`JobContext::all_tenants`): hạn lưu là của cả bản cài, cố ý không lọc theo khách.
        let tx = all.begin_write().await?;
        let events =
            tx.delete::<EventRow>().filter(EventRow::OCCURRED_AT.lt(raw_before)).exec().await?;
        let daily =
            tx.delete::<DailyRow>().filter(DailyRow::DAY.lt(kept_before.clone())).exec().await?;
        tx.delete::<FunnelDailyRow>().filter(FunnelDailyRow::DAY.lt(kept_before)).exec().await?;
        let keys = tx.delete::<DayKeyRow>().filter(DayKeyRow::DAY.lt(today)).exec().await?;
        // Dấu "đã gộp" chỉ cần cho ngày còn sự kiện thô.
        tx.delete::<RollupRow>().filter(RollupRow::DAY.lt(day_of(raw_before))).exec().await?;
        tx.commit().await?;
        Throttle::new("analytics", 1, std::time::Duration::from_secs(60))?
            .purge(database, now - Duration::from_hours(1))
            .await?;
        let cleaned = Cleaned { events, daily, keys };
        if cleaned != Cleaned::default() {
            tracing::info!(events, daily, keys, "analytics cleanup");
        }
        Ok(cleaned)
    }
}

impl AnalyticsService {
    /// Gỡ `user_id` khỏi sự kiện của mọi người ở khách `tenant` không còn đồng ý theo dõi theo
    /// người; trả số sự kiện đã gỡ.
    pub(crate) async fn forget_withdrawn(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let users: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<EventRow>()
            .filter(EventRow::USER_ID.is_not_null())
            .select((EventRow::USER_ID,))
            .group_by(EventRow::USER_ID)
            .all()
            .await?
            .into_iter()
            .filter_map(|(user,)| user)
            .collect();
        if users.is_empty() {
            return Ok(0);
        }
        let granted = match &self.consents {
            Some(ledger) => {
                let subjects: Vec<ConsentSubject> =
                    users.iter().copied().map(ConsentSubject::User).collect();
                ledger.granted_many(tenant.id(), &subjects, &personal_key()).await?
            }
            None => vec![false; users.len()],
        };
        let withdrawn: Vec<Uuid> = users
            .into_iter()
            .zip(granted)
            .filter_map(|(user, granted)| (!granted).then_some(user))
            .collect();
        let mut forgotten = 0;
        for chunk in withdrawn.chunks(500) {
            forgotten += forget_users(tenant, chunk).await?;
        }
        Ok(forgotten)
    }
}

/// Gỡ `user_id` khỏi mọi sự kiện của `users` ở khách `tenant`.
pub(crate) async fn forget_users(tenant: &TenantContext, users: &[Uuid]) -> Result<u64, Error> {
    if users.is_empty() {
        return Ok(0);
    }
    let tx = tenant.db().begin_write().await?;
    let forgotten = tx
        .update::<EventRow>()
        .set(EventRow::USER_ID, None)
        .filter(EventRow::USER_ID.is_in(users.iter().copied().map(Some)))
        .exec()
        .await?;
    tx.commit().await?;
    Ok(forgotten)
}

/// Người dùng rút đồng ý (`compliance.consent_withdrawn`) hay bị xoá (`auth.user_deleted`).
pub(crate) struct Forget(pub Arc<AnalyticsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Forget {
    async fn handle(&self, delivered: &Delivered) -> Result<(), Error> {
        if let Some(user) = autoxide_kernel::privacy::deleted_user(delivered) {
            forget_users(&delivered.tenant, &[user]).await?;
            return Ok(());
        }
        // Rút đồng ý: payload không nói của ai, nên hỏi lại sổ đồng ý cho mọi người còn gắn sự kiện.
        // Mục đích khác thì bỏ qua; mục đích rỗng không có trong sổ (mục đích là bắt buộc).
        let purpose = delivered.payload.get("purpose").and_then(Value::as_str);
        if purpose == Some(PERSONAL_PURPOSE) {
            self.0.forget_withdrawn(&delivered.tenant).await?;
        }
        Ok(())
    }
}

// Dữ liệu cá nhân: sự kiện còn gắn với người dùng (chỉ có khi người đó đồng ý).
#[autoxide_kernel::async_trait]
impl PersonalData for AnalyticsService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

/// Phần dữ liệu cá nhân của `analytics` khi module đang tắt (chế độ nghỉ, bước 70 P9): xuất sự kiện
/// còn gắn với người dùng, và gỡ `user_id` khi tài khoản bị xoá — cùng hàm với lúc bật, không cần
/// service. Rút đồng ý thì không: module tắt không nhận event nào ngoài `auth.user_deleted`.
pub(crate) struct DormantPrivacy;

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, delivered: &Delivered) -> Result<(), Error> {
        if let Some(user) = autoxide_kernel::privacy::deleted_user(delivered) {
            forget_users(&delivered.tenant, &[user]).await?;
        }
        Ok(())
    }
}

/// Sự kiện còn gắn với người `user_id`.
async fn export(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let rows = tenant
        .db()
        .read()
        .find::<EventRow>()
        .filter(EventRow::USER_ID.eq(Some(user_id)))
        .order_asc(EventRow::OCCURRED_AT)
        .all()
        .await?;
    let events: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "occurred_at": row.occurred_at,
                "type": row.r#type,
                "path": row.path,
                "object": row.object,
                "site": row.site_org_id,
            })
        })
        .collect();
    Ok(json!({ "events": events }))
}
