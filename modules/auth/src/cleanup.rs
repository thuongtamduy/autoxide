//! Job định kỳ dọn dữ liệu đã hết hạn của module `auth`: refresh token hết hạn hay đã thu hồi, lượt MFA, token một
//! lần, lời mời, nghi thức passkey, token / client OAuth, phiên "xem như", số điện thoại chờ mã đã hết hạn. Không có job này các bảng đó lớn mãi. Số
//! đếm đăng nhập sai (`auth_throttle`) và token form đã dùng (`auth_antispam_nonces`) do kernel dọn mỗi giờ.

use std::collections::BTreeMap;

use autoxide_kernel::time::{Duration, Timestamp};

use autoxide_kernel::db::{AllTenants, Col, Cond, Expr, Queries as _, Record, Tenant, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use uuid::Uuid;

use crate::invitation::InvitationRow;
use crate::oauth::entity::{ClientRow, GrantRow, RevokedTokenRow, TokenRow};
use crate::passkey::entity::CeremonyRow;
use crate::session::challenge::ChallengeRow;
use crate::session::entity::RefreshTokenRow;
use crate::view_as::{ViewAsConsentRow, ViewAsSessionRow};

/// Loại job (cũng là tên lịch).
pub(crate) const KIND: &str = "auth.cleanup";

/// Chạy mỗi giờ.
pub(crate) fn schedule() -> Schedule {
    Schedule::new(KIND, KIND, std::time::Duration::from_secs(3600))
}

/// Lịch chạy một lần mỗi database: quét dòng hết hạn của MỌI khách trên database đó (bảng lớn nhanh thì bằng index
/// `…_sweep_idx`); không ghi event.
pub(crate) struct Cleanup {
    /// Xoá tài khoản tự đăng ký bỏ dở (`AUTOXIDE_AUTH_UNVERIFIED_SIGNUP_DAYS`); `None`: giữ.
    pub signups: Option<Signups>,
}

/// Dọn tài khoản tự đăng ký chưa từng xác minh email, chưa từng đăng nhập, quá `days` ngày: đăng ký hàng loạt bằng địa
/// chỉ của người khác không để lại tài khoản mãi, và chủ thật của địa chỉ đăng ký lại được.
pub(crate) struct Signups {
    pub users: std::sync::Arc<crate::user::UserService>,
    pub tenants: autoxide_kernel::tenancy::TenantDirectory,
    pub days: u64,
}

/// Số tài khoản bỏ dở xoá tối đa mỗi lượt (mỗi tài khoản một transaction và event); còn thì lượt sau.
const SIGNUPS_PER_RUN: u64 = 500;

impl Signups {
    async fn run(&self, sweep: &AllTenants<'_>, now: Timestamp) -> Result<u64, Error> {
        use crate::pending_registration::PendingRegistrationRow;
        let cutoff = now - Duration::from_days(i64::try_from(self.days).unwrap_or(i64::MAX));
        let mut removed = 0;
        // Theo trang của `user_id` (UUIDv7): dòng còn giữ (đã đăng nhập, có role) không chắn các dòng sau mãi.
        let mut after = Uuid::nil();
        loop {
            // tenant-scope: job dọn của cả database; mỗi tài khoản xoá ở đúng khách của nó, qua đường xoá chuẩn.
            let page = sweep
                .read()
                .find::<PendingRegistrationRow>()
                .filter(PendingRegistrationRow::CREATED_AT.lt(cutoff))
                .filter(PendingRegistrationRow::USER_ID.gt(after))
                .order_asc(PendingRegistrationRow::USER_ID)
                .limit(SIGNUPS_PER_RUN)
                .all()
                .await?;
            let full = page.len() as u64 == SIGNUPS_PER_RUN;
            for row in page {
                after = row.user_id;
                removed += self.remove(sweep, &row).await?;
            }
            if !full || removed >= SIGNUPS_PER_RUN {
                break;
            }
        }
        if removed > 0 {
            tracing::info!(removed, "abandoned sign-ups deleted");
        }
        Ok(removed)
    }

    /// Xoá tài khoản của dấu `row` nếu nó vẫn là đăng ký bỏ dở (1), bỏ dấu đã cũ của tài khoản đã xác minh (0).
    async fn remove(
        &self,
        sweep: &AllTenants<'_>,
        row: &crate::pending_registration::PendingRegistrationRow,
    ) -> Result<u64, Error> {
        use crate::pending_registration::PendingRegistrationRow;
        let id = autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id.as_uuid());
        let tenant = match self.tenants.open_other_tenant(id, &crate::cross_tenant::CLEANUP).await {
            Ok(tenant) => tenant,
            Err(error) if error.kind() == autoxide_kernel::error::ErrorKind::NotFound => {
                return Ok(0);
            }
            Err(error) => return Err(error),
        };
        match abandoned(&tenant, row.user_id).await? {
            Some(true) => {}
            Some(false) => return Ok(0),
            // Email đã xác minh theo đường khác: dấu cũ, bỏ.
            None => {
                let write = sweep.begin_write().await?;
                write
                    .delete::<PendingRegistrationRow>()
                    .filter(PendingRegistrationRow::TENANT_ID.eq(row.tenant_id))
                    .filter(PendingRegistrationRow::USER_ID.eq(row.user_id))
                    .exec()
                    .await?;
                write.commit().await?;
                return Ok(0);
            }
        }
        // Xét lại dưới khoá dòng trong chính transaction xoá: tài khoản vừa được xác minh / đăng nhập thì không xoá.
        match self.users.delete_abandoned_signup(&tenant, row.user_id).await {
            Ok(deleted) => Ok(u64::from(deleted)),
            // Không xoá được (vd quản trị viên cuối cùng): để lại, ghi log.
            Err(error) => {
                tracing::warn!(user_id = %row.user_id, %error, "abandoned sign-up not deleted");
                Ok(0)
            }
        }
    }
}

/// Tài khoản `user_id` vẫn là đăng ký bỏ dở (đọc bản mới nhất ngay trước khi xoá): `Some(true)` khi email chưa xác
/// minh, chưa từng đăng nhập, không giữ role nào; `Some(false)` khi chưa xác minh nhưng đã dùng; `None` khi email đã
/// xác minh (hay tài khoản không còn).
async fn abandoned(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    user_id: Uuid,
) -> Result<Option<bool>, Error> {
    use crate::user::entity::UserRow;
    let latest = tenant.db().read_latest();
    let Some(account) = latest
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::EMAIL_VERIFIED_AT.is_null())
        .one()
        .await?
    else {
        return Ok(None);
    };
    if account.last_sign_in_at.is_some() {
        return Ok(Some(false));
    }
    let has_role = latest
        .find::<crate::role::entity::UserRoleRow>()
        .filter(crate::role::entity::UserRoleRow::USER_ID.eq(user_id))
        .exists()
        .await?;
    Ok(Some(!has_role))
}

/// Refresh token chỉ hết hạn (không thu hồi) được giữ chừng này ngày rồi mới xoá: việc nền bắt đầu từ phiên đó chạy
/// tiếp tối đa chừng ấy sau khi phiên hết hạn vì không hoạt động.
pub(crate) const KEEP_EXPIRED_SESSION_DAYS: i64 = 7;

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        let day_ago = now - Duration::from_hours(24);
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?;
        let mut removed = 0;
        // Số đếm hạn mức đăng nhập (`auth_throttle`) và token form đã dùng (`auth_antispam_nonces`) không dọn ở đây:
        // kernel dọn mọi bảng `<module>_throttle`, `<module>_antispam_nonces` mỗi giờ
        // (quá 25 giờ, mỗi lô tự commit, không giữ khoá ghi suốt lượt dọn).
        // Refresh token hết hạn quá [`KEEP_EXPIRED_SESSION_DAYS`] ngày, hay đã thu hồi hơn một ngày (gửi lại token đã
        // xoá vẫn bị từ chối như token lạ). Token chỉ hết hạn giữ thêm vài ngày: việc nền bắt đầu từ phiên đó vẫn chạy
        // (`Authenticator::session_active`: hết hạn không phải bị kết thúc) — xoá ngay thì phiên "biến mất" và việc
        // dừng sau giờ dọn kế tiếp, nhất là khi khách đặt hạn không hoạt động 60 phút.
        // Hai lệnh, mỗi lệnh dùng một index (`OR` của hai cột không dùng được index nào).
        let token = Key::id(RefreshTokenRow::ID);
        let expired_long_ago = now - Duration::from_days(KEEP_EXPIRED_SESSION_DAYS);
        removed += delete(&sweep, token, RefreshTokenRow::EXPIRES_AT.lt(expired_long_ago)).await?;
        removed += delete(&sweep, token, RefreshTokenRow::REVOKED_AT.lt(Some(day_ago))).await?;
        removed +=
            delete(&sweep, Key::id(ChallengeRow::ID), ChallengeRow::EXPIRES_AT.lt(now)).await?;
        // Token đặt lại mật khẩu và xác minh email đã hết hạn hay đã dùng (bảng `auth_tokens`
        // của kernel).
        let transaction = sweep.begin_write().await?;
        removed += autoxide_kernel::unstable::tokens::OneTimeTokens::new("auth")
            .purge(&transaction, now)
            .await?;
        transaction.commit().await?;
        // Lời mời hết hạn quá lâu; event audit của nó giữ.
        let stale = now - Duration::from_days(crate::invitation::KEEP_DAYS);
        removed += delete(
            &sweep,
            Key::tenant_and_id(InvitationRow::TENANT_ID, InvitationRow::ID),
            InvitationRow::EXPIRES_AT.lt(stale),
        )
        .await?;
        // Nghi thức passkey bỏ dở.
        removed +=
            delete(&sweep, Key::id(CeremonyRow::ID), CeremonyRow::EXPIRES_AT.lt(now)).await?;
        // Token OAuth (mã, access, refresh) hết hạn; client đăng ký động chưa từng dùng sau 30 ngày hay bỏ rơi 90 ngày
        // (client dùng lại thì tự đăng ký lại; grant đã cấp không phụ thuộc dòng client).
        removed += delete(
            &sweep,
            Key::tenant_and_id(TokenRow::TENANT_ID, TokenRow::ID),
            TokenRow::EXPIRES_AT.lt(now),
        )
        .await?;
        // Dấu vết refresh token của grant đã thu hồi: giữ tới hạn của chính token.
        let traces = RevokedTokenRow::EXPIRES_AT.lt(now);
        removed += delete(
            &sweep,
            Key::tenant_and_id(RevokedTokenRow::TENANT_ID, RevokedTokenRow::ID),
            traces,
        )
        .await?;
        let unused = Cond::all()
            .with(ClientRow::LAST_USED_AT.is_null())
            .with(ClientRow::CREATED_AT.lt(now - Duration::from_days(30)));
        removed +=
            delete(&sweep, Key::tenant_and_id(ClientRow::TENANT_ID, ClientRow::ID), unused).await?;
        let abandoned = ClientRow::LAST_USED_AT.lt(Some(now - Duration::from_days(90)));
        removed +=
            delete(&sweep, Key::tenant_and_id(ClientRow::TENANT_ID, ClientRow::ID), abandoned)
                .await?;
        // Grant con của đổi token (sống vài phút) hết hạn quá 30 ngày: danh sách của người dùng không phình mãi; event
        // audit của nó giữ.
        let exchanged = Cond::all()
            .with(GrantRow::PARENT_GRANT_ID.is_not_null())
            .with(GrantRow::EXPIRES_AT.lt(now - Duration::from_days(30)));
        removed += delete(&sweep, Key::tenant_and_id(GrantRow::TENANT_ID, GrantRow::ID), exchanged)
            .await?;
        // "Xem như": mã đồng ý hết hạn; phiên hết hạn quá 90 ngày (event audit của nó giữ).
        removed +=
            delete(&sweep, Key::id(ViewAsConsentRow::ID), ViewAsConsentRow::EXPIRES_AT.lt(now))
                .await?;
        let old_views = ViewAsSessionRow::EXPIRES_AT.lt(now - Duration::from_days(90));
        removed += delete(&sweep, Key::id(ViewAsSessionRow::ID), old_views).await?;
        // Số điện thoại chờ mã đã hết hạn: số gõ nhầm (có thể của người khác) không nằm lại mãi. Dòng chỉ có số chờ thì
        // xoá; dòng có số đã xác minh thì chỉ bỏ phần chờ.
        removed += expired_phone_codes(&sweep, now).await?;
        if let Some(signups) = &self.signups {
            removed += signups.run(&sweep, now).await?;
        }
        tracing::info!(removed, "expired sign-in data removed");
        Ok(())
    }
}

/// Bỏ số chờ đã hết hạn mã ở `auth_user_phone` (index `auth_user_phone_code_sweep_idx`); không ghi event — số chờ chưa
/// từng thành số của tài khoản.
async fn expired_phone_codes(sweep: &AllTenants<'_>, now: Timestamp) -> Result<u64, Error> {
    use crate::phone::PhoneRow;
    let expired = PhoneRow::CODE_EXPIRES_AT.lt(Some(now));
    let orphan = Cond::all().with(expired.clone()).with(PhoneRow::NUMBER.is_null());
    let mut removed = delete(sweep, Key::id(PhoneRow::USER_ID), orphan).await?;
    let transaction = sweep.begin_write().await?;
    removed += transaction
        .update::<PhoneRow>()
        .set(PhoneRow::PENDING_NUMBER, None)
        .set(PhoneRow::CODE_HASH, None)
        .set(PhoneRow::CODE_EXPIRES_AT, None)
        .set(PhoneRow::UPDATED_AT, now)
        .filter(expired)
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(removed)
}

/// Số dòng xoá mỗi lô: mỗi lô là một transaction ngắn, nên trên SQLite kết nối ghi duy nhất
/// không bị giữ suốt lúc dọn một bảng lớn.
const BATCH: u64 = 1000;

/// Khoá chính của bảng `R`: lệnh xoá lọc đúng các cột này. Bảng khoá chính chỉ là `id` mà lọc thêm khách thì SQLite đi theo
/// một index bắt đầu bằng `tenant_id` và đọc mọi dòng của khách; bảng khoá chính `(tenant_id, id)` mà lọc mỗi `id` thì
/// đọc cả bảng, và hai khách có thể có dòng cùng `id`.
struct Key<R> {
    tenant: Option<Col<R, TenantKey>>,
    id: Col<R, Uuid>,
}

impl<R> Clone for Key<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for Key<R> {}

impl<R> Key<R> {
    /// Khoá chính là một mình cột `id` (hay `user_id`).
    fn id(id: Col<R, Uuid>) -> Self {
        Key { tenant: None, id }
    }

    /// Khoá chính là `(tenant_id, id)`.
    fn tenant_and_id(tenant: Col<R, TenantKey>, id: Col<R, Uuid>) -> Self {
        Key { tenant: Some(tenant), id }
    }
}

/// Khoá chính của một dòng đã chọn; khách là `None` ở bảng khoá chính chỉ là `id`.
type RowKey = (Option<TenantKey>, Uuid);

/// Xoá mọi dòng của `R` thoả `condition`, theo lô [`BATCH`] dòng, mỗi lô một transaction; chạy như nhau trên SQLite và
/// Postgres.
async fn delete<R: Record<Scope = Tenant>>(
    sweep: &AllTenants<'_>,
    key: Key<R>,
    condition: Cond<R>,
) -> Result<u64, Error> {
    let mut removed = 0;
    loop {
        let rows = pick(sweep, key, &condition).await?;
        // Hết việc khi lô CHỌN được không đầy. Không xét số dòng XOÁ được: nó nhỏ hơn khi có dòng vừa được dùng lại,
        // trong khi vẫn còn lô sau. Vòng lặp luôn dừng: dòng đã chọn thì hoặc bị xoá, hoặc thôi thoả điều kiện.
        let last = (rows.len() as u64) < BATCH;
        removed += delete_picked(sweep, key, &condition, rows).await?;
        if last {
            return Ok(removed);
        }
    }
}

/// Một lô dòng thoả `condition`, đọc ngoài transaction ghi. `read_latest`: bản sao đọc trễ thì lô sau trả lại đúng các
/// dòng vừa xoá, vòng lặp không dừng.
async fn pick<R: Record<Scope = Tenant>>(
    sweep: &AllTenants<'_>,
    key: Key<R>,
    condition: &Cond<R>,
) -> Result<Vec<RowKey>, Error> {
    // tenant-scope: job dọn của cả database; mỗi dòng xoá theo đúng khoá chính của nó ở `delete_picked`.
    let latest = sweep.read_latest();
    let rows = latest.find::<R>().filter(condition.clone()).limit(BATCH);
    Ok(match key.tenant {
        Some(tenant) => {
            let rows: Vec<(TenantKey, Uuid)> = rows.select((tenant, key.id)).all().await?;
            rows.into_iter().map(|(tenant, id)| (Some(tenant), id)).collect()
        }
        None => {
            let rows: Vec<(Uuid,)> = rows.select((key.id,)).all().await?;
            rows.into_iter().map(|(id,)| (None, id)).collect()
        }
    })
}

/// Xoá các dòng `rows` còn thoả `condition`, trong một transaction; bảng khoá chính `(tenant_id, id)` thì mỗi khách một
/// lệnh. Điều kiện nằm lại trong lệnh xoá: dòng được dùng lại hay gia hạn sau lúc chọn thì ở lại. Nó bọc trong `CASE` để
/// database không đi theo index của các cột đó (index theo khách: đọc mọi dòng của khách): SQLite chỉ còn đường khoá chính, Postgres cũng vậy khi có thống kê.
async fn delete_picked<R: Record<Scope = Tenant>>(
    sweep: &AllTenants<'_>,
    key: Key<R>,
    condition: &Cond<R>,
    rows: Vec<RowKey>,
) -> Result<u64, Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let mut by_tenant: BTreeMap<Option<TenantKey>, Vec<Uuid>> = BTreeMap::new();
    for (tenant, id) in rows {
        by_tenant.entry(tenant).or_default().push(id);
    }
    let still_expired = Expr::case_when(condition.clone(), Expr::value(1_i64), Expr::value(0_i64))
        .eq(Expr::value(1_i64));
    let transaction = sweep.begin_write().await?;
    let mut removed = 0;
    for (owner, ids) in by_tenant {
        let mut delete =
            transaction.delete::<R>().filter(key.id.is_in(ids)).filter(still_expired.clone());
        if let Some((tenant, owner)) = key.tenant.zip(owner) {
            delete = delete.filter(tenant.eq(owner));
        }
        removed += delete.exec().await?;
    }
    transaction.commit().await?;
    Ok(removed)
}

#[cfg(test)]
mod tests;
