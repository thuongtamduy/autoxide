//! Job định kỳ dọn dữ liệu đã hết hạn của module `auth`: số đếm đăng nhập sai cũ,
//! refresh token hết hạn hay đã thu hồi, lượt MFA hết hạn. Không có job này các bảng
//! đó lớn mãi (D-047).

use autoxide_kernel::time::{Duration, Timestamp};

use autoxide_kernel::db::{AllTenants, Col, Cond, Queries as _, Record, Tenant};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use uuid::Uuid;

use crate::invitation::InvitationRow;
use crate::oauth::entity::{ClientRow, GrantRow, TokenRow};
use crate::passkey::entity::CeremonyRow;
use crate::session::challenge::ChallengeRow;
use crate::session::entity::RefreshTokenRow;

/// Loại job (cũng là tên lịch).
pub(crate) const KIND: &str = "auth.cleanup";

/// Chạy mỗi giờ.
pub(crate) fn schedule() -> Schedule {
    Schedule::new(KIND, KIND, std::time::Duration::from_secs(3600))
}

/// Lịch chạy một lần mỗi database (bước 33): quét dòng hết hạn của MỌI khách trên database đó
/// bằng các index `…_sweep_idx`; không ghi event nên không cần biết khách của từng dòng.
pub(crate) struct Cleanup;

#[async_trait::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        let day_ago = now - Duration::from_hours(24);
        let sweep = job.all_tenants("expired sign-in data of every tenant");
        let mut removed = 0;
        // Số đếm của cửa sổ đã qua lâu và không còn khoá (bảng `auth_throttle` của kernel).
        let throttle = autoxide_kernel::throttle::Throttle::new(
            "auth",
            1,
            std::time::Duration::from_secs(60),
        )?;
        removed += throttle.purge(&job.database, day_ago).await?;
        // Refresh token đã hết hạn, hay đã thu hồi hơn một ngày (gửi lại token đã xoá
        // vẫn bị từ chối như token lạ).
        // Hai lệnh, mỗi lệnh dùng một index (`OR` của hai cột không dùng được index nào).
        let token = RefreshTokenRow::ID;
        removed += delete(&sweep, token, RefreshTokenRow::EXPIRES_AT.lt(now)).await?;
        removed += delete(&sweep, token, RefreshTokenRow::REVOKED_AT.lt(Some(day_ago))).await?;
        removed += delete(&sweep, ChallengeRow::ID, ChallengeRow::EXPIRES_AT.lt(now)).await?;
        // Token đặt lại mật khẩu và xác minh email đã hết hạn hay đã dùng (bảng `auth_tokens`
        // của kernel).
        let transaction = sweep.begin_write().await?;
        removed += autoxide_kernel::tokens::OneTimeTokens::new("auth")
            .purge(&transaction, now)
            .await?;
        transaction.commit().await?;
        // Lời mời hết hạn quá lâu (D-312); event audit của nó giữ.
        let stale = now - Duration::from_days(crate::invitation::KEEP_DAYS);
        removed += delete(&sweep, InvitationRow::ID, InvitationRow::EXPIRES_AT.lt(stale)).await?;
        // Nghi thức passkey bỏ dở.
        removed += delete(&sweep, CeremonyRow::ID, CeremonyRow::EXPIRES_AT.lt(now)).await?;
        // Token OAuth (mã, access, refresh) hết hạn; client đăng ký động chưa từng dùng sau 30 ngày hay bỏ rơi 90 ngày
        // (client dùng lại thì tự đăng ký lại; grant đã cấp không phụ thuộc dòng client) — D-20261126-mcp-oauth.
        removed += delete(&sweep, TokenRow::ID, TokenRow::EXPIRES_AT.lt(now)).await?;
        let unused = Cond::all()
            .with(ClientRow::LAST_USED_AT.is_null())
            .with(ClientRow::CREATED_AT.lt(now - Duration::from_days(30)));
        removed += delete(&sweep, ClientRow::ID, unused).await?;
        let abandoned = ClientRow::LAST_USED_AT.lt(Some(now - Duration::from_days(90)));
        removed += delete(&sweep, ClientRow::ID, abandoned).await?;
        // Grant con của đổi token (sống vài phút) hết hạn quá 30 ngày: danh sách của người dùng không phình mãi; event
        // audit của nó giữ (D-20261128-agent-token-exchange).
        let exchanged = Cond::all()
            .with(GrantRow::PARENT_GRANT_ID.is_not_null())
            .with(GrantRow::EXPIRES_AT.lt(now - Duration::from_days(30)));
        removed += delete(&sweep, GrantRow::ID, exchanged).await?;
        tracing::info!(removed, "expired sign-in data removed");
        Ok(())
    }
}

/// Số dòng xoá mỗi lệnh: mỗi lệnh là một transaction ngắn, nên trên SQLite kết nối ghi duy nhất
/// không bị giữ suốt lúc dọn một bảng lớn.
const BATCH: u64 = 1000;

/// Xoá mọi dòng của `R` thoả `condition`, theo lô [`BATCH`] dòng: mỗi lô một transaction — đọc ID của lô (`LIMIT`)
/// rồi xoá theo ID; chạy như nhau trên SQLite và Postgres.
async fn delete<R: Record<Scope = Tenant>>(
    sweep: &AllTenants<'_>,
    id: Col<R, Uuid>,
    condition: Cond<R>,
) -> Result<u64, Error> {
    let mut removed = 0;
    loop {
        let transaction = sweep.begin_write().await?;
        let ids: Vec<Uuid> = transaction
            .find::<R>()
            .filter(condition.clone())
            .limit(BATCH)
            .select((id,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let deleted = if ids.is_empty() {
            0
        } else {
            transaction.delete::<R>().filter(id.is_in(ids)).exec().await?
        };
        transaction.commit().await?;
        removed += deleted;
        if deleted < BATCH {
            return Ok(removed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::event::Actor;
    use autoxide_testkit::TestDatabase;
    use sea_orm::{ConnectionTrait as _, Statement};

    use crate::session::LoginOutcome;
    use crate::user::NewUser;

    async fn count(database: &Database, table: &str) -> i64 {
        let backend = database.write().get_database_backend();
        let sql = format!("SELECT COUNT(*) AS n FROM {table}");
        let row = database
            .write()
            .query_one_raw(Statement::from_string(backend, sql))
            .await
            .unwrap()
            .unwrap();
        row.try_get("", "n").unwrap()
    }

    async fn age(database: &Database, sql: &str) {
        let backend = database.write().get_database_backend();
        database.write().execute_raw(Statement::from_string(backend, sql)).await.unwrap();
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
            services.sessions.login(&tenant, "bob@example.com", "wrong", None).await.unwrap_err();
            services.sessions.login(&tenant, "eve@example.com", "wrong", None).await.unwrap_err();
            // Một token và một số đếm đã cũ.
            age(&database, "UPDATE auth_refresh_token SET expires_at = created_at").await;
            services
                .sessions
                .login(&tenant, "ada@example.com", "correct horse battery staple", None)
                .await
                .unwrap();
            age(
                &database,
                "UPDATE auth_throttle SET window_started_at = '2000-01-01 00:00:00+00:00'",
            )
            .await;
            services.sessions.login(&tenant, "bob@example.com", "wrong", None).await.unwrap_err();
            assert_eq!(count(&database, "auth_refresh_token").await, 3);

            let context =
                JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1);
            Cleanup.run(&context).await.unwrap();

            // Còn token mới nhất (chưa hết hạn) và hai số đếm vừa ghi của bob (cặp email + địa
            // chỉ, và cả email — D-20261121-login-throttle-pair).
            assert_eq!(count(&database, "auth_refresh_token").await, 1);
            assert_eq!(count(&database, "auth_throttle").await, 2);
            assert!(services.sessions.refresh(Some(&tenant), &old.refresh_token).await.is_err());
        })
        .await
        .unwrap();
    }
}
