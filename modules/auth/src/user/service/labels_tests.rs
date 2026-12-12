//! Nhãn của tài khoản và role trong yêu cầu chờ duyệt: chỉ người có quyền đọc tương ứng thấy, email chỉ với
//! `auth.read_personal`, không bao giờ của khách khác. Cả SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::resource::RecordLabels as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::role::RoleInput;
use crate::role::labels::RoleLabels;
use crate::user::NewUser;
use crate::user::labels::UserLabels;

fn reader(permissions: &[&str]) -> Principal {
    Principal::new(Uuid::now_v7(), permissions.iter().map(|name| (*name).to_owned()))
}

fn new_user(email: &str, name: &str) -> NewUser {
    NewUser { email: email.to_owned(), name: name.to_owned(), password: None }
}

#[tokio::test]
async fn nhan_tai_khoan_theo_quyen_nguoi_doc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let users = &services.users;
        let bob = users
            .create(&tenant, Actor::system(), new_user("bob@example.com", "Bob"))
            .await
            .unwrap()
            .id;
        let ann = users
            .create_end_user(&tenant, Actor::system(), new_user("ann@example.com", "Ann"))
            .await
            .unwrap()
            .id;
        let other = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "shop-b",
            "Shop B",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            services.database.clone(),
        );
        let theirs =
            users.create(&other, Actor::system(), new_user("x@example.com", "X")).await.unwrap().id;
        let ids = [bob, ann, theirs, Uuid::now_v7()];

        let none = UserLabels.labels(&tenant, &reader(&[]), &ids).await.unwrap();
        assert!(none.is_empty(), "{none:?}");
        let staff = UserLabels.labels(&tenant, &reader(&["auth.users.read"]), &ids).await.unwrap();
        assert_eq!(staff.len(), 1, "{staff:?}");
        assert_eq!(staff[&bob], "Bob");
        let personal = reader(&["auth.users.read", "auth.end_users.read", "auth.read_personal"]);
        let both = UserLabels.labels(&tenant, &personal, &ids).await.unwrap();
        assert_eq!(both.len(), 2, "khách khác và id lạ vắng: {both:?}");
        assert_eq!(both[&bob], "Bob <bob@example.com>");
        assert_eq!(both[&ann], "Ann <ann@example.com>");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_role_theo_quyen_nguoi_doc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let input = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            grants: Vec::new(),
            name: "editor".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
        };
        let role = services.roles.create(&tenant, Actor::system(), input).await.unwrap().id;
        let ids = [role, Uuid::now_v7()];

        let none = RoleLabels.labels(&tenant, &reader(&["auth.users.read"]), &ids).await.unwrap();
        assert!(none.is_empty(), "{none:?}");
        let named = RoleLabels.labels(&tenant, &reader(&["auth.roles.read"]), &ids).await.unwrap();
        assert_eq!(named.len(), 1, "{named:?}");
        assert_eq!(named[&role], "editor");
    })
    .await
    .unwrap();
}
