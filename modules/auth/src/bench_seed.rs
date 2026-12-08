//! `autoxide task auth.bench_seed` (bước 39 B1): sinh người dùng cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `auth_user`
//! của chính module theo lô, đúng định dạng như `UserService::create` (email chuẩn hoá,
//! `search_text`, realm), nhưng không phát event: dữ liệu giả không cần audit hay mail chào.
//! Mọi người dùng chung một mật khẩu (`BENCH_PASSWORD`), hash MỘT lần: hash Argon2id cho mỗi người
//! sẽ tốn hàng phút mà không đo được gì.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use uuid::Uuid;

use crate::password::Passwords;
use crate::user::entity::{self, UserRow};

/// Mật khẩu của mọi người dùng sinh ra (bài đo đăng nhập dùng nó).
pub(crate) const BENCH_PASSWORD: &str = "correct horse battery staple";

/// Khoá trong file ID.
pub(crate) const IDS_KEY: &str = bench_seed::USERS_KEY;

pub(crate) fn task(tenants: TenantDirectory) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make `count` made-up users (default 5000) for load tests, all with the password \
             `correct horse battery staple`, and write their ids to the `ids` file. Refuses to run \
             unless the customer has at most one user.",
            Arc::new(Seed { tenants }),
        ),
        Task::argument,
    )
}

struct Seed {
    tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, 5_000)?;
        let tenant = self
            .tenants
            .open_tenant_by_slug(&args.tenant, &crate::cross_tenant::BENCH_SEED)
            .await?;
        let existing = tenant.db().read().find::<UserRow>().count().await?;
        if existing > 1 {
            return Err(bench_seed::refused(&format!(
                "the customer already has {existing} users; seed only a fresh database"
            )));
        }
        let hash = Passwords::new().hash(BENCH_PASSWORD.to_owned()).await?;
        let rows = rows(tenant.id(), args.count, &hash, now());
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        bench_seed::insert_records(&tenant.db(), rows).await?;
        bench_seed::write_ids(&args.ids, IDS_KEY, &ids)?;
        Ok(format!("Made {} users; ids written to `{}`.", ids.len(), args.ids.display()))
    }
}

/// Dòng `auth_user` của `count` người dùng giả, tạo rải trong hai năm trước `now`.
fn rows(tenant_id: TenantId, count: u64, hash: &str, now: Timestamp) -> Vec<UserRow> {
    let mut random = Pseudo::new(0xA17E);
    (0..count)
        .map(|index| {
            let email = format!("bench-user-{index}@example.com");
            let name = format!("{} {index}", random.sentence(2));
            let created =
                now - Duration::from_mins(i64::try_from(random.below(1_051_200)).unwrap_or(0));
            UserRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant_id),
                search_text: autoxide_kernel::unstable::search::fold(&format!("{email} {name}")),
                email,
                name,
                password_hash: Some(hash.to_owned()),
                disabled_at: None,
                email_verified_at: Some(created),
                created_at: created,
                updated_at: created,
                last_sign_in_at: None,
                locale: None,
                time_zone: None,
                realm: entity::realm_str(autoxide_kernel::access::Realm::Staff).to_owned(),
                phone_key: None,
            }
        })
        .collect()
}

fn now() -> Timestamp {
    Timestamp::now()
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::bench_seed::CONFIRM;

    use super::*;

    #[tokio::test]
    async fn sinh_nguoi_dung_roi_tu_choi_chay_lan_hai() {
        TestDatabase::run(async |test| {
            let database = crate::testing::database(test).await;
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            let task =
                task(autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()));
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(report.starts_with("Made 1500 users"), "{report}");
            assert_eq!(bench_seed::read_ids(&ids, IDS_KEY).unwrap().len(), 1500);
            let all = autoxide_testkit::all_tenants(&database);
            assert_eq!(all.read().find::<UserRow>().count().await.unwrap(), 1500);
            // Lần hai: database đã có dữ liệu → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}
