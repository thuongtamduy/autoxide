//! Token đặt lại mật khẩu và xác minh email chuyển sang bảng chung của kernel (`auth_tokens`). Token còn hạn, chưa dùng được chép sang (link trong mail đã gửi vẫn dùng được); hai
//! bảng cũ bị bỏ.

use autoxide_kernel::db::{MigrationDb, Queries};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataStep, Plan};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::tokens::tokens_migration;
use uuid::Uuid;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0019_move_tokens"
    }

    fn up(&self, plan: &mut Plan) {
        tokens_migration("m0019_move_tokens", "auth").up(plan);
        plan.data(CopyTokens);
        plan.drop_table("auth_password_reset");
        plan.drop_table("auth_email_verification");
    }

    fn down(&self, plan: &mut Plan) {
        // Dựng lại hai bảng cũ đúng như m0011, m0013 (+ cột của m0012 không chạm hai bảng
        // này); token đang chờ không được chép ngược — người dùng xin mail mới.
        super::m0011_create_password_reset::Migration.up(plan);
        super::m0013_create_email_verification::Migration.up(plan);
        tokens_migration("m0019_move_tokens", "auth").down(plan);
    }
}

/// Chép token còn hạn, chưa dùng của hai bảng cũ sang `auth_tokens`.
struct CopyTokens;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for CopyTokens {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let now = Timestamp::now();
        for (table, purpose, email) in [
            ("auth_password_reset", "password_reset", "CAST(NULL AS TEXT)"),
            ("auth_email_verification", "email_verification", "email"),
        ] {
            // tenant-scope: migration chép mọi dòng của bảng cũ, chưa có `tenant_id` ở thời migration này.
            let rows = db
                .sql(&format!(
                    "SELECT id, user_id, {email}, token_hash, expires_at, created_at FROM {table} \
                     WHERE used_at IS NULL AND expires_at > :now"
                ))
                .bind("now", now)
                .all::<(Uuid, Uuid, Option<String>, String, Timestamp, Timestamp)>()
                .await?;
            for (id, user_id, data, token_hash, expires_at, created_at) in rows {
                db.sql(
                    "INSERT INTO auth_tokens (id, purpose, subject, data, token_hash, expires_at, created_at) \
                     VALUES (:id, :purpose, :subject, :data, :token_hash, :expires_at, :created_at)",
                )
                .bind("id", id)
                .bind("purpose", purpose.to_owned())
                .bind("subject", user_id.to_string())
                .bind("data", data)
                .bind("token_hash", token_hash)
                .bind("expires_at", expires_at)
                .bind("created_at", created_at)
                .execute()
                .await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::config::{Config, ConfigReader, ConfigSource};
    use autoxide_kernel::database::Database;
    use autoxide_kernel::migration::{Migrator, ModuleMigrations};
    use autoxide_kernel::secret::sha256;
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::tokens::OneTimeTokens;
    use autoxide_testkit::TestDatabase;

    use super::*;

    /// Token còn hạn trong hai bảng cũ vẫn dùng được sau khi chuyển; token đã dùng không sang.
    #[tokio::test]
    async fn token_cu_con_dung_duoc_sau_khi_chuyen() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let database =
                Database::connect(&reader.finish(config).unwrap().0.database).await.unwrap();
            let mut before = crate::migration::all();
            before.truncate(18);
            Migrator::new(vec![ModuleMigrations::new("auth", before)])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            let user = Uuid::now_v7();
            let now = Timestamp::now();
            let later = now + Duration::from_hours(1);
            let tx = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            tx.sql(
                "INSERT INTO auth_user (id, email, name, created_at, updated_at, search_text) \
                 VALUES (:id, 'ada@example.com', 'Ada', :now, :now, 'ada')",
            )
            .bind("id", user)
            .bind("now", now)
            .execute()
            .await
            .unwrap();
            for (token, used_at) in [("reset-live", None), ("reset-used", Some(now))] {
                tx.sql(
                    "INSERT INTO auth_password_reset (id, user_id, token_hash, expires_at, used_at, created_at) \
                     VALUES (:id, :user, :hash, :later, :used_at, :now)",
                )
                .bind("id", Uuid::now_v7())
                .bind("user", user)
                .bind("hash", sha256(token))
                .bind("later", later)
                .bind("used_at", used_at)
                .bind("now", now)
                .execute()
                .await
                .unwrap();
            }
            tx.sql(
                "INSERT INTO auth_email_verification \
                 (id, user_id, email, token_hash, expires_at, used_at, created_at) \
                 VALUES (:id, :user, 'ada@example.com', :hash, :later, NULL, :now)",
            )
            .bind("id", Uuid::now_v7())
            .bind("user", user)
            .bind("hash", sha256("verify-live"))
            .bind("later", later)
            .bind("now", now)
            .execute()
            .await
            .unwrap();
            tx.commit().await.unwrap();

            Migrator::new(vec![ModuleMigrations::new("auth", crate::migration::all())])
                .unwrap()
                .up(&database)
                .await
                .unwrap();

            let tokens = OneTimeTokens::new("auth");
            let reset = tokens
                .consume(
                    &autoxide_kernel::db::executor_for_tests(database.write()),
                    &autoxide_kernel::tenancy::TenantContext::default_on(database.clone()),
                    "password_reset",
                    "reset-live",
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reset.subject, user.to_string());
            assert!(
                tokens
                    .consume(
                        &autoxide_kernel::db::executor_for_tests(database.write()),
                        &autoxide_kernel::tenancy::TenantContext::default_on(database.clone()),
                        "password_reset",
                        "reset-used"
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
            let verify = tokens
                .consume(
                    &autoxide_kernel::db::executor_for_tests(database.write()),
                    &autoxide_kernel::tenancy::TenantContext::default_on(database.clone()),
                    "email_verification",
                    "verify-live",
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(verify.data.as_deref(), Some("ada@example.com"));
        })
        .await
        .unwrap();
    }
}
