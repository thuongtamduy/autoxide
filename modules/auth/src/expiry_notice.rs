//! Job định kỳ ghi event khi key của tài khoản dịch vụ hay token SCIM sắp hết hạn: không ai đăng nhập bằng chúng nên không ai
//! thấy chúng sắp hết, tới lúc chương trình hay việc đồng bộ nhân viên dừng. Mỗi key / token một event
//! (`auth.api_key_expiring`, `auth.scim_token_expiring`), ở chính khách của nó; module khác nghe để báo người có quyền.
//! Key của người thật không nằm ở đây: chủ của nó thấy hạn trong danh sách key của mình.

use std::collections::HashMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::api_key::ACTIVE;
use crate::api_key::entity::KeyRow;
use crate::events;
use crate::scim::entity::ScimTokenRow;

/// Loại job (cũng là tên lịch).
pub(crate) const KIND: &str = "auth.expiry_notices";

/// Báo trước chừng này ngày; key / token sống ngắn hơn hai lần chừng đó thì báo khi đã qua nửa đời ([`due`]).
const NOTICE_DAYS: i64 = 14;

/// Số dòng đọc mỗi lượt.
const PAGE: u64 = 500;

/// Chạy mỗi giờ.
pub(crate) fn schedule() -> Schedule {
    Schedule::new(KIND, KIND, std::time::Duration::from_secs(3600))
}

pub(crate) struct ExpiryNotices {
    pub tenants: TenantDirectory,
    pub outbox: Outbox,
}

/// Tới lúc báo chưa: đã trong [`NOTICE_DAYS`] ngày cuối (câu truy vấn lọc) VÀ đã qua nửa đời — key tạo cho một tuần không bị
/// báo ngay lúc tạo.
fn due(created_at: Timestamp, expires_at: Timestamp, now: Timestamp) -> bool {
    now.as_unix_seconds() >= created_at.as_unix_seconds().midpoint(expires_at.as_unix_seconds())
}

#[autoxide_kernel::async_trait]
impl JobHandler for ExpiryNotices {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?;
        let now = Timestamp::now();
        let soon = Some(now + Duration::from_days(NOTICE_DAYS));
        let mut opened = HashMap::new();
        let mut after = Uuid::nil();
        loop {
            // tenant-scope: job định kỳ của cả database; mỗi event ghi ở đúng khách của key.
            let page = sweep
                .read_latest()
                .find::<KeyRow>()
                .filter(KeyRow::KIND.eq(crate::user::entity::SERVICE.to_owned()))
                .filter(KeyRow::STATUS.eq(ACTIVE.to_owned()))
                .filter(KeyRow::EXPIRES_AT.gt(Some(now)))
                .filter(KeyRow::EXPIRES_AT.lte(soon))
                .filter(KeyRow::EXPIRY_NOTICED_AT.is_null())
                .filter(KeyRow::ID.gt(after))
                .order_asc(KeyRow::ID)
                .limit(PAGE)
                .all()
                .await?;
            let Some(last) = page.last() else { break };
            after = last.id;
            for row in page {
                if row.expires_at.is_some_and(|at| due(row.created_at, at, now))
                    && let Some(tenant) = self.open(&mut opened, row.tenant_id.as_uuid()).await?
                {
                    self.key(&tenant, &row, now).await?;
                }
            }
        }
        // Mỗi khách nhiều nhất vài token, nên đọc hết một lượt. tenant-scope: như trên.
        let tokens = sweep
            .read_latest()
            .find::<ScimTokenRow>()
            .filter(ScimTokenRow::EXPIRES_AT.gt(Some(now)))
            .filter(ScimTokenRow::EXPIRES_AT.lte(soon))
            .filter(ScimTokenRow::EXPIRY_NOTICED_AT.is_null())
            .all()
            .await?;
        for row in tokens {
            if row.expires_at.is_some_and(|at| due(row.created_at, at, now))
                && let Some(tenant) = self.open(&mut opened, row.tenant_id.as_uuid()).await?
            {
                self.token(&tenant, &row, now).await?;
            }
        }
        Ok(())
    }
}

impl ExpiryNotices {
    /// Khách `id`, mở một lần mỗi lượt chạy. `None`: khách không còn trong sổ — bỏ qua, không dừng lượt của khách khác.
    async fn open(
        &self,
        opened: &mut HashMap<Uuid, Option<TenantContext>>,
        id: Uuid,
    ) -> Result<Option<TenantContext>, Error> {
        if let Some(tenant) = opened.get(&id) {
            return Ok(tenant.clone());
        }
        let reason = &crate::cross_tenant::CLEANUP;
        let tenant = match self.tenants.open_other_tenant(TenantId::from_uuid(id), reason).await {
            Ok(tenant) => Some(tenant),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            // Khách tạm không mở được (vd database của khách không trả lời): lượt sau báo, không chặn khách khác.
            Err(error) => {
                tracing::warn!(tenant_id = %id, %error, "tenant skipped in this round of expiry notices");
                None
            }
        };
        opened.insert(id, tenant.clone());
        Ok(tenant)
    }

    /// Ghi event cho key `seen` — trừ khi từ lúc đọc nó đã bị thu hồi, được thay, đổi hạn hay đã có lượt khác báo.
    async fn key(
        &self,
        tenant: &TenantContext,
        seen: &KeyRow,
        now: Timestamp,
    ) -> Result<(), Error> {
        let Some(expires_at) = seen.expires_at else { return Ok(()) };
        let transaction = tenant.db().begin_write().await?;
        let claimed = transaction
            .update::<KeyRow>()
            .set(KeyRow::EXPIRY_NOTICED_AT, Some(now))
            .filter(KeyRow::ID.eq(seen.id))
            .filter(KeyRow::EXPIRES_AT.eq(seen.expires_at))
            .filter(KeyRow::EXPIRY_NOTICED_AT.is_null())
            .exec()
            .await?;
        if claimed == 0 {
            return transaction.rollback().await;
        }
        let key = events::ApiKeySnapshot {
            user_id: seen.user_id,
            org_id: seen.org_id,
            name: seen.name.clone(),
            prefix: seen.prefix.clone(),
        };
        let after = events::ExpiringApiKey { id: seen.id, key, expires_at };
        let subject = Some(format!("auth.api_key:{}", seen.id));
        let event = events::ApiKeyExpiring { after };
        self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(api_key_id = %seen.id, "service key expires soon");
        Ok(())
    }

    /// Như [`key`](Self::key) cho token SCIM.
    async fn token(
        &self,
        tenant: &TenantContext,
        seen: &ScimTokenRow,
        now: Timestamp,
    ) -> Result<(), Error> {
        let Some(expires_at) = seen.expires_at else { return Ok(()) };
        let transaction = tenant.db().begin_write().await?;
        let claimed = transaction
            .update::<ScimTokenRow>()
            .set(ScimTokenRow::EXPIRY_NOTICED_AT, Some(now))
            .filter(ScimTokenRow::ID.eq(seen.id))
            .filter(ScimTokenRow::EXPIRES_AT.eq(seen.expires_at))
            .filter(ScimTokenRow::EXPIRY_NOTICED_AT.is_null())
            .exec()
            .await?;
        if claimed == 0 {
            return transaction.rollback().await;
        }
        let after = events::ExpiringScimToken {
            token: crate::scim::token_snapshot(seen),
            created_by: seen.created_by,
            expires_at,
        };
        let subject = Some(format!("auth.scim_token:{}", seen.id));
        let event = events::ScimTokenExpiring { after };
        self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(scim_token_id = %seen.id, "SCIM token expires soon");
        Ok(())
    }
}

#[cfg(test)]
#[path = "expiry_notice_tests.rs"]
mod tests;
