//! Job định kỳ dọn dữ liệu đã hết hạn của module `auth`: refresh token hết hạn hay đã thu hồi, lượt MFA, token một
//! lần, lời mời, nghi thức passkey, token / client OAuth, phiên "xem như", số điện thoại chờ mã đã hết hạn. Không có job này các bảng đó lớn mãi. Số
//! đếm đăng nhập sai (`auth_throttle`) và token form đã dùng (`auth_antispam_nonces`) do kernel dọn mỗi giờ.

use std::collections::BTreeMap;

use autoxide_kernel::time::{Duration, Timestamp};

use autoxide_kernel::db::{AllTenants, Col, Cond, Queries as _, Record, Tenant, TenantKey};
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

/// Lịch chạy một lần mỗi database: quét dòng hết hạn của MỌI khách trên database đó
/// bằng các index `…_sweep_idx`; không ghi event nên không cần biết khách của từng dòng.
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
        let token = (RefreshTokenRow::TENANT_ID, RefreshTokenRow::ID);
        let expired_long_ago = now - Duration::from_days(KEEP_EXPIRED_SESSION_DAYS);
        removed += delete(&sweep, token, RefreshTokenRow::EXPIRES_AT.lt(expired_long_ago)).await?;
        removed += delete(&sweep, token, RefreshTokenRow::REVOKED_AT.lt(Some(day_ago))).await?;
        removed += delete(
            &sweep,
            (ChallengeRow::TENANT_ID, ChallengeRow::ID),
            ChallengeRow::EXPIRES_AT.lt(now),
        )
        .await?;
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
            (InvitationRow::TENANT_ID, InvitationRow::ID),
            InvitationRow::EXPIRES_AT.lt(stale),
        )
        .await?;
        // Nghi thức passkey bỏ dở.
        removed += delete(
            &sweep,
            (CeremonyRow::TENANT_ID, CeremonyRow::ID),
            CeremonyRow::EXPIRES_AT.lt(now),
        )
        .await?;
        // Token OAuth (mã, access, refresh) hết hạn; client đăng ký động chưa từng dùng sau 30 ngày hay bỏ rơi 90 ngày
        // (client dùng lại thì tự đăng ký lại; grant đã cấp không phụ thuộc dòng client).
        removed +=
            delete(&sweep, (TokenRow::TENANT_ID, TokenRow::ID), TokenRow::EXPIRES_AT.lt(now))
                .await?;
        // Dấu vết refresh token của grant đã thu hồi: giữ tới hạn của chính token.
        let traces = RevokedTokenRow::EXPIRES_AT.lt(now);
        removed +=
            delete(&sweep, (RevokedTokenRow::TENANT_ID, RevokedTokenRow::ID), traces).await?;
        let unused = Cond::all()
            .with(ClientRow::LAST_USED_AT.is_null())
            .with(ClientRow::CREATED_AT.lt(now - Duration::from_days(30)));
        removed += delete(&sweep, (ClientRow::TENANT_ID, ClientRow::ID), unused).await?;
        let abandoned = ClientRow::LAST_USED_AT.lt(Some(now - Duration::from_days(90)));
        removed += delete(&sweep, (ClientRow::TENANT_ID, ClientRow::ID), abandoned).await?;
        // Grant con của đổi token (sống vài phút) hết hạn quá 30 ngày: danh sách của người dùng không phình mãi; event
        // audit của nó giữ.
        let exchanged = Cond::all()
            .with(GrantRow::PARENT_GRANT_ID.is_not_null())
            .with(GrantRow::EXPIRES_AT.lt(now - Duration::from_days(30)));
        removed += delete(&sweep, (GrantRow::TENANT_ID, GrantRow::ID), exchanged).await?;
        // "Xem như": mã đồng ý hết hạn; phiên hết hạn quá 90 ngày (event audit của nó giữ).
        removed += delete(
            &sweep,
            (ViewAsConsentRow::TENANT_ID, ViewAsConsentRow::ID),
            ViewAsConsentRow::EXPIRES_AT.lt(now),
        )
        .await?;
        let old_views = ViewAsSessionRow::EXPIRES_AT.lt(now - Duration::from_days(90));
        removed +=
            delete(&sweep, (ViewAsSessionRow::TENANT_ID, ViewAsSessionRow::ID), old_views).await?;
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
    let mut removed = delete(sweep, (PhoneRow::TENANT_ID, PhoneRow::USER_ID), orphan).await?;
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

/// Hai cột nhận ra một dòng của `R`: khách và ID (hay cột đóng vai ID, như `user_id`).
type Key<R> = (Col<R, TenantKey>, Col<R, Uuid>);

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
    (tenant, id): Key<R>,
    condition: &Cond<R>,
) -> Result<Vec<(TenantKey, Uuid)>, Error> {
    // tenant-scope: job dọn của cả database; mỗi dòng xoá theo đúng khách của nó ở `delete_picked`.
    sweep
        .read_latest()
        .find::<R>()
        .filter(condition.clone())
        .limit(BATCH)
        .select((tenant, id))
        .all()
        .await
}

/// Xoá các dòng `rows` còn thoả `condition`, trong một transaction. Mỗi khách một lệnh theo `(tenant_id, id)`: khoá
/// chính của nhiều bảng ở đây là cặp đó, nên chỉ `id` thì vừa không nhận ra đúng một dòng vừa phải quét cả bảng.
/// Điều kiện nằm lại trong lệnh xoá: dòng được dùng lại hay gia hạn sau lúc chọn thì ở lại.
async fn delete_picked<R: Record<Scope = Tenant>>(
    sweep: &AllTenants<'_>,
    (tenant, id): Key<R>,
    condition: &Cond<R>,
    rows: Vec<(TenantKey, Uuid)>,
) -> Result<u64, Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let mut by_tenant: BTreeMap<TenantKey, Vec<Uuid>> = BTreeMap::new();
    for (tenant, id) in rows {
        by_tenant.entry(tenant).or_default().push(id);
    }
    let transaction = sweep.begin_write().await?;
    let mut removed = 0;
    for (owner, ids) in by_tenant {
        removed += transaction
            .delete::<R>()
            .filter(tenant.eq(owner))
            .filter(id.is_in(ids))
            .filter(condition.clone())
            .exec()
            .await?;
    }
    transaction.commit().await?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::tenancy::TenantId;
    use autoxide_testkit::TestDatabase;

    use crate::session::LoginOutcome;
    use crate::user::NewUser;

    async fn count(database: &Database, table: &str) -> i64 {
        crate::testing::count_rows(database, table).await
    }

    /// Tài khoản tự đăng ký quá hạn, chưa xác minh, chưa từng đăng nhập: xoá (qua đường xoá chuẩn, có event). Đã đăng
    /// nhập, còn mới, hay đã xác minh: giữ (dấu cũ của tài khoản đã xác minh thì bỏ).
    #[tokio::test]
    async fn don_dang_ky_bo_do_giu_tai_khoan_dang_dung() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = services.tenant.clone();
            let database = services.database.clone();
            let register = async |email: &str| {
                let input = NewUser {
                    email: email.to_owned(),
                    name: "Someone".to_owned(),
                    password: Some("correct horse battery staple".to_owned()),
                };
                let realm = autoxide_kernel::access::Realm::Staff;
                let prepared = services.users.prepare_new(&tenant, input, realm).await.unwrap();
                services.users.insert_registered(&tenant, prepared).await.unwrap().id
            };
            let abandoned = register("abandoned@example.com").await;
            let used = register("used@example.com").await;
            let verified = register("verified@example.com").await;
            let fresh = register("fresh@example.com").await;
            services
                .sessions
                .login(&tenant, "used@example.com", "correct horse battery staple", None)
                .await
                .unwrap();
            crate::user::entity_for_tests::verify_email(&tenant, verified).await;
            let older = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            older
                .update::<crate::pending_registration::PendingRegistrationRow>()
                .set(
                    crate::pending_registration::PendingRegistrationRow::CREATED_AT,
                    Timestamp::now() - Duration::from_days(8),
                )
                .filter(crate::pending_registration::PendingRegistrationRow::USER_ID.ne(fresh))
                .exec()
                .await
                .unwrap();
            older.commit().await.unwrap();

            let signups = Signups {
                users: services.users.clone(),
                tenants: autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                days: 7,
            };
            let context =
                JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
                    .declared_by(&crate::testing::manifest());
            Cleanup { signups: Some(signups) }.run(&context).await.unwrap();

            let left = async |id: Uuid| services.users.get(&tenant, id).await.unwrap().is_some();
            assert!(!left(abandoned).await);
            assert!(left(used).await);
            assert!(left(verified).await);
            assert!(left(fresh).await);
            // Dấu còn lại: tài khoản đã dùng mà chưa xác minh, và tài khoản mới.
            assert_eq!(count(&database, "auth_pending_registration").await, 2);
        })
        .await
        .unwrap();
    }

    /// Client OAuth của khách `tenant`, dùng lần cuối lúc `last_used_at`.
    fn client(tenant: TenantId, id: Uuid, last_used_at: Timestamp) -> ClientRow {
        ClientRow {
            tenant_id: TenantKey::new(tenant),
            id,
            client_id: format!("client-{id}"),
            client_name: "Client".to_owned(),
            redirect_uris: "[]".to_owned(),
            created_at: last_used_at,
            last_used_at: Some(last_used_at),
        }
    }

    async fn insert_clients(sweep: &AllTenants<'_>, rows: Vec<ClientRow>) {
        let write = sweep.begin_write().await.unwrap();
        write.insert_many(rows).exec().await.unwrap();
        write.commit().await.unwrap();
    }

    /// Các dòng client còn lại (khách, id), sắp theo thứ tự.
    async fn clients_left(sweep: &AllTenants<'_>) -> Vec<(TenantKey, Uuid)> {
        let columns = (ClientRow::TENANT_ID, ClientRow::ID);
        let mut left: Vec<(TenantKey, Uuid)> =
            sweep.read_latest().find::<ClientRow>().select(columns).all().await.unwrap();
        left.sort();
        left
    }

    const CLIENT_KEY: Key<ClientRow> = (ClientRow::TENANT_ID, ClientRow::ID);

    fn unused_for_90_days(now: Timestamp) -> Cond<ClientRow> {
        ClientRow::LAST_USED_AT.lt(Some(now - Duration::from_days(90)))
    }

    /// Khoá chính là `(tenant_id, id)`: hai khách có thể có dòng cùng `id`. Dòng hết hạn của khách này bị xoá, dòng còn
    /// hạn của khách kia ở lại.
    #[tokio::test]
    async fn hai_khach_trung_id_chi_xoa_dong_het_han() {
        TestDatabase::run(async |test| {
            let database = crate::testing::database(test).await;
            let sweep = autoxide_testkit::all_tenants(&database);
            let now = Timestamp::now();
            let old = now - Duration::from_days(91);
            let (ours, theirs) =
                (TenantId::from_uuid(Uuid::now_v7()), TenantId::from_uuid(Uuid::now_v7()));
            let id = Uuid::now_v7();
            insert_clients(&sweep, vec![client(ours, id, old), client(theirs, id, now)]).await;

            let trace = |tenant: TenantId, expires_at: Timestamp| RevokedTokenRow {
                tenant_id: TenantKey::new(tenant),
                id,
                grant_id: Uuid::now_v7(),
                token_hash: "hash".to_owned(),
                used: true,
                expires_at,
            };
            let write = sweep.begin_write().await.unwrap();
            let traces = [trace(ours, old), trace(theirs, now + Duration::from_days(1))];
            write.insert_many(traces).exec().await.unwrap();
            write.commit().await.unwrap();

            let context =
                JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
                    .declared_by(&crate::testing::manifest());
            Cleanup { signups: None }.run(&context).await.unwrap();

            assert_eq!(clients_left(&sweep).await, [(TenantKey::new(theirs), id)]);
            let columns = (RevokedTokenRow::TENANT_ID, RevokedTokenRow::ID);
            let traces: Vec<(TenantKey, Uuid)> =
                sweep.read_latest().find::<RevokedTokenRow>().select(columns).all().await.unwrap();
            assert_eq!(traces, [(TenantKey::new(theirs), id)]);
        })
        .await
        .unwrap();
    }

    /// Dòng được dùng lại sau lúc chọn và trước lúc xoá thì ở lại; các dòng khác của lô vẫn bị xoá.
    #[tokio::test]
    async fn dong_dung_lai_giua_chon_va_xoa_thi_con() {
        TestDatabase::run(async |test| {
            let database = crate::testing::database(test).await;
            let sweep = autoxide_testkit::all_tenants(&database);
            let now = Timestamp::now();
            let old = now - Duration::from_days(91);
            let tenant = TenantId::from_uuid(Uuid::now_v7());
            let (reused, abandoned) = (Uuid::now_v7(), Uuid::now_v7());
            let rows = vec![client(tenant, reused, old), client(tenant, abandoned, old)];
            insert_clients(&sweep, rows).await;

            let condition = unused_for_90_days(now);
            let picked = pick(&sweep, CLIENT_KEY, &condition).await.unwrap();
            assert_eq!(picked.len(), 2);
            use_again(&sweep, reused, now).await;
            let removed = delete_picked(&sweep, CLIENT_KEY, &condition, picked).await.unwrap();

            assert_eq!(removed, 1);
            assert_eq!(clients_left(&sweep).await, [(TenantKey::new(tenant), reused)]);
        })
        .await
        .unwrap();
    }

    async fn use_again(sweep: &AllTenants<'_>, id: Uuid, now: Timestamp) {
        let write = sweep.begin_write().await.unwrap();
        write
            .update::<ClientRow>()
            .set(ClientRow::LAST_USED_AT, Some(now))
            .filter(ClientRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
    }

    /// Nhiều hơn hai lô, của nhiều khách: dọn hết trong một lượt, dòng còn hạn ở lại.
    #[tokio::test]
    async fn nhieu_hon_mot_lo_van_don_het() {
        TestDatabase::run(async |test| {
            let database = crate::testing::database(test).await;
            let sweep = autoxide_testkit::all_tenants(&database);
            let now = Timestamp::now();
            let old = now - Duration::from_days(91);
            let tenants: Vec<TenantId> =
                (0..3).map(|_| TenantId::from_uuid(Uuid::now_v7())).collect();
            let expired = 2 * BATCH + 1;
            let mut rows: Vec<ClientRow> = tenants
                .iter()
                .cycle()
                .take(usize::try_from(expired).unwrap())
                .map(|tenant| client(*tenant, Uuid::now_v7(), old))
                .collect();
            let fresh = Uuid::now_v7();
            rows.push(client(tenants[0], fresh, now));
            insert_clients(&sweep, rows).await;

            let removed = delete(&sweep, CLIENT_KEY, unused_for_90_days(now)).await.unwrap();

            assert_eq!(removed, expired);
            assert_eq!(clients_left(&sweep).await, [(TenantKey::new(tenants[0]), fresh)]);
        })
        .await
        .unwrap();
    }

    /// Lượt dọn chạy trong lúc một transaction khác đang ghi "vừa dùng" cho một dòng của lô đầu: dòng đó ở lại, và lô đầu xoá
    /// thiếu một dòng không làm lượt dọn dừng trước lô sau. Khoảng chờ chỉ để hai bên chồng nhau; kết quả phải đúng dù
    /// bên nào đi trước.
    #[tokio::test]
    async fn dong_dang_duoc_dung_lai_khong_bi_xoa_va_khong_dung_luot_don() {
        TestDatabase::run(async |test| {
            let database = crate::testing::database(test).await;
            let sweep = autoxide_testkit::all_tenants(&database);
            let now = Timestamp::now();
            let old = now - Duration::from_days(91);
            let tenant = TenantId::from_uuid(Uuid::now_v7());
            // Cũ nhất và chèn đầu tiên: nằm trong lô đầu dù database đi theo index hay theo thứ tự bảng.
            let reused = Uuid::now_v7();
            let mut rows = vec![client(tenant, reused, old - Duration::from_days(1))];
            rows.extend((0..BATCH + 5).map(|_| client(tenant, Uuid::now_v7(), old)));
            insert_clients(&sweep, rows).await;

            let using = sweep.begin_write().await.unwrap();
            using
                .update::<ClientRow>()
                .set(ClientRow::LAST_USED_AT, Some(now))
                .filter(ClientRow::ID.eq(reused))
                .exec()
                .await
                .unwrap();
            let commit = async {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                using.commit().await.unwrap();
            };
            let (removed, ()) =
                tokio::join!(delete(&sweep, CLIENT_KEY, unused_for_90_days(now)), commit);

            assert_eq!(removed.unwrap(), BATCH + 5);
            assert_eq!(clients_left(&sweep).await, [(TenantKey::new(tenant), reused)]);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn don_client_oauth_dang_ky_dong_khong_dung_giu_client_con_dung() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = services.tenant.clone();
            let database = services.database.clone();
            let now = Timestamp::now();
            let days = |count: i64| now - Duration::from_days(count);
            // (tên, tạo lúc, dùng lần cuối, còn sau khi dọn)
            let cases = [
                ("fresh", now, None, true),
                ("never-used", days(31), None, false),
                ("in-use", days(100), Some(days(10)), true),
                ("abandoned", days(100), Some(days(91)), false),
            ];
            let transaction = tenant.db().begin_write().await.unwrap();
            for (name, created_at, last_used_at, _) in cases {
                transaction
                    .insert(ClientRow {
                        tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                        id: Uuid::now_v7(),
                        client_id: format!("client-{name}"),
                        client_name: name.to_owned(),
                        redirect_uris: "[]".to_owned(),
                        created_at,
                        last_used_at,
                    })
                    .exec()
                    .await
                    .unwrap();
            }
            transaction.commit().await.unwrap();

            let context =
                JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
                    .declared_by(&crate::testing::manifest());
            Cleanup { signups: None }.run(&context).await.unwrap();

            let mut left: Vec<String> = tenant
                .db()
                .read()
                .find::<ClientRow>()
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|row| row.client_name)
                .collect();
            left.sort();
            let mut kept: Vec<String> =
                cases.iter().filter(|case| case.3).map(|case| case.0.to_owned()).collect();
            kept.sort();
            assert_eq!(left, kept);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn don_du_lieu_het_han_giu_du_lieu_con_dung() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = services.tenant.clone();
            let database = services.database.clone();
            let input = NewUser {
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
                password: Some("correct horse battery staple".to_owned()),
            };
            services.users.create(&tenant, Actor::system(), input).await.unwrap();
            let old = match services
                .sessions
                .login(&tenant, "ada@example.com", "correct horse battery staple", None)
                .await
                .unwrap()
            {
                LoginOutcome::Tokens(tokens) => tokens,
                LoginOutcome::MfaRequired { .. } => panic!("no MFA here"),
            };
            services
                .sessions
                .login(&tenant, "ada@example.com", "correct horse battery staple", None)
                .await
                .unwrap();
            // Một token đã hết hạn quá thời gian giữ (`KEEP_EXPIRED_SESSION_DAYS`).
            let long_ago = Timestamp::now() - Duration::from_days(KEEP_EXPIRED_SESSION_DAYS + 1);
            let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            write
                .update::<RefreshTokenRow>()
                .set(RefreshTokenRow::EXPIRES_AT, long_ago)
                .exec()
                .await
                .unwrap();
            write.commit().await.unwrap();
            services
                .sessions
                .login(&tenant, "ada@example.com", "correct horse battery staple", None)
                .await
                .unwrap();
            assert_eq!(count(&database, "auth_refresh_token").await, 3);

            let context =
                JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
                    .declared_by(&crate::testing::manifest());
            Cleanup { signups: None }.run(&context).await.unwrap();

            // Còn token mới nhất (chưa hết hạn).
            assert_eq!(count(&database, "auth_refresh_token").await, 1);
            assert!(services.sessions.refresh(Some(&tenant), &old.refresh_token).await.is_err());
        })
        .await
        .unwrap();
    }
}
