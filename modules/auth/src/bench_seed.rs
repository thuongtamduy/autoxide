//! `autoxide task auth.bench_seed`: sinh người dùng cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `auth_user`
//! của chính module theo lô, đúng định dạng như `UserService::create` (email chuẩn hoá,
//! `search_text`, `name_folded`, realm), nhưng không phát event: dữ liệu giả không cần audit hay mail chào.
//! Mọi người dùng chung một mật khẩu (`BENCH_PASSWORD`), hash MỘT lần: hash Argon2id cho mỗi người
//! sẽ tốn hàng phút mà không đo được gì.
//!
//! Mỗi người dùng còn giữ role `bench-member` (một permission đọc) ở nút gốc — membership như người dùng thật, để
//! đường nóng nạp quyền đọc bảng `auth_user_role` có cỡ thật. Người dùng có sẵn (admin mà bài đo đăng nhập) ghi vào
//! khoá `admins` của file ID cho các module khác dồn dữ liệu "theo người" cho họ.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use uuid::Uuid;

use crate::password::Passwords;
use crate::role::entity::{RolePermissionRow, RoleRow, UserRoleRow};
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
             unless the tenant has at most one user.",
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
        let admins: Vec<Uuid> = tenant
            .db()
            .read_latest()
            .find::<UserRow>()
            // Hai dòng đủ biết khách đã có dữ liệu chưa; không đọc cả bảng của một database lớn.
            .limit(2)
            .all()
            .await?
            .into_iter()
            .map(|row| row.id)
            .collect();
        if admins.len() > 1 {
            return Err(bench_seed::refused(&format!(
                "the tenant already has {} users; seed only a fresh database",
                admins.len()
            )));
        }
        let hash = Passwords::new().hash(BENCH_PASSWORD.to_owned()).await?;
        let tenant_key = TenantKey::new(tenant.id());
        let now = now();
        let role = member_role(tenant_key, now);
        let role_id = role.id;
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(role).exec().await?;
        transaction.insert(member_permission(tenant_key, role_id)).exec().await?;
        transaction.commit().await?;
        // Sinh theo lô (không giữ cả trăm nghìn dòng trong bộ nhớ); cùng hạt giống nên hai lượt ra cùng dữ liệu.
        let mut random = Pseudo::new(0xA17E);
        let mut ids = Vec::with_capacity(usize::try_from(args.count).unwrap_or(0));
        bench_seed::insert_generated(&tenant.db(), args.count, |index| {
            let row = user(tenant_key, index, &hash, now, &mut random);
            ids.push(row.id);
            row
        })
        .await?;
        let root = root_of(tenant.id()).as_uuid();
        let mut members = Pseudo::new(0xA17F);
        bench_seed::insert_generated(&tenant.db(), ids.len() as u64, |index| {
            let user_id = ids.get(usize::try_from(index).unwrap_or(0)).copied().unwrap_or_default();
            let created = bench_seed::moment_before(now, Duration::from_days(365), &mut members);
            UserRoleRow {
                id: bench_seed::id_at(created, &mut members),
                tenant_id: tenant_key,
                user_id,
                role_id,
                org_id: Some(root),
                created_at: created,
                conditions: None,
                eligible: false,
            }
        })
        .await?;
        bench_seed::write_ids(&args.ids, IDS_KEY, &ids)?;
        bench_seed::write_ids(&args.ids, bench_seed::ADMINS_KEY, &admins)?;
        Ok(format!(
            "Made {} users with a `{MEMBER_ROLE}` role each; ids written to `{}`.",
            ids.len(),
            args.ids.display()
        ))
    }
}

/// Tên role mọi người dùng giả giữ.
const MEMBER_ROLE: &str = "bench-member";

fn member_role(tenant_id: TenantKey, now: Timestamp) -> RoleRow {
    RoleRow {
        id: Uuid::now_v7(),
        tenant_id,
        name: MEMBER_ROLE.to_owned(),
        description: "Made-up members of the benchmark dataset.".to_owned(),
        all_permissions: false,
        requires_mfa: false,
        created_at: now,
        updated_at: now,
    }
}

fn member_permission(tenant_id: TenantKey, role_id: Uuid) -> RolePermissionRow {
    RolePermissionRow {
        id: Uuid::now_v7(),
        tenant_id,
        role_id,
        permission: "auth.users.read".to_owned(),
        // Giá trị như cột lưu (`role/entity.rs`): hằng của service là riêng tư trong `role::service`.
        scope: "subtree".to_owned(),
        effect: "allow".to_owned(),
    }
}

/// Dòng `auth_user` của người dùng giả thứ `index`, tạo rải trong hai năm trước `now`.
pub(crate) fn user(
    tenant_id: TenantKey,
    index: u64,
    hash: &str,
    now: Timestamp,
    random: &mut Pseudo,
) -> UserRow {
    let email = format!("bench-user-{index}@example.com");
    let name = format!("{} {index}", random.sentence(2));
    let created = bench_seed::moment_before(now, Duration::from_days(730), random);
    UserRow {
        id: bench_seed::id_at(created, random),
        tenant_id,
        search_text: crate::user::search_text(&email, &name),
        name_folded: crate::user::name_folded(&name),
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
        kind: entity::PERSON.to_owned(),
    }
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
            assert_eq!(all.read().find::<UserRoleRow>().count().await.unwrap(), 1500);
            assert!(bench_seed::read_ids(&ids, bench_seed::ADMINS_KEY).unwrap().is_empty());
            // Lần hai: database đã có dữ liệu → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}
