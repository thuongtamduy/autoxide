//! Việc chạy đồng thời trên tài khoản dịch vụ (trần 50 mỗi khách; tạo key cùng lúc với khoá) và migration
//! `m0003_service_accounts` (lên, xuống, lên lại; đổi key `service` cũ của người thật thành `human`).

use std::sync::Arc;

use autoxide_kernel::access::ActorKind;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_testkit::TestDatabase;

use super::keys::new_key;
use crate::api::{Accounts, NewAccount};
use crate::api_key::KeyKind as _;
use crate::api_key::NewApiKey;
use crate::http::test_support::PASSWORD;
use crate::service_account::{MAX_PER_TENANT, ServiceAccountChanges, ServiceAccounts};

async fn admin(services: &crate::testing::Services) -> autoxide_kernel::access::Principal {
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    let root = Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
    services.roles.principal(&services.tenant, root.id).await.unwrap()
}

/// Tạo đồng thời vượt trần: đúng `MAX_PER_TENANT` lần thành công, phần còn lại `auth.service_account_limit`.
#[tokio::test]
async fn tran_moi_khach_dung_khi_tao_dong_thoi() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let boss = admin(&services).await;
        let attempts = MAX_PER_TENANT + 5;
        let mut tasks = Vec::new();
        for index in 0..attempts {
            let (users, roles) = (services.users.clone(), services.roles.clone());
            let (tenant, boss) = (services.tenant.clone(), boss.clone());
            tasks.push(tokio::spawn(async move {
                let accounts = ServiceAccounts { users: &users, roles: &roles };
                accounts.create(&tenant, &boss, format!("sync {index}")).await
            }));
        }
        let mut made = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => made += 1,
                Err(error) => assert_eq!(error.code(), "auth.service_account_limit", "{error:?}"),
            }
        }
        assert_eq!(made, MAX_PER_TENANT);
    })
    .await
    .unwrap();
}

/// Tạo key cùng lúc với khoá tài khoản dịch vụ: thứ tự nào cũng được, nhưng không bao giờ còn key sống trên tài khoản
/// đã khoá.
#[tokio::test]
async fn tao_key_dong_thoi_voi_khoa_khong_de_lot_key() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let boss = admin(&services).await;
        let reader = super::role(&services, "reader", &["auth.users.read"], false).await;
        let users = Arc::clone(&services.users);
        let accounts = ServiceAccounts { users: &users, roles: &services.roles };
        for round in 0..3 {
            let account = accounts.create(&tenant, &boss, format!("sync {round}")).await.unwrap();
            services
                .roles
                .set_memberships(
                    &tenant,
                    &boss,
                    account.id,
                    vec![(tenant.id().as_uuid(), vec![reader])],
                )
                .await
                .unwrap();
            let disable = ServiceAccountChanges { disabled: Some(true), ..Default::default() };
            let (made, disabled) = tokio::join!(
                services.api_keys.create_for_service_account(
                    &tenant,
                    &boss,
                    account.id,
                    new_key(&["auth.users.read"])
                ),
                accounts.update(&tenant, &boss, account.id, disable, None),
            );
            disabled.unwrap();
            if let Err(error) = &made {
                assert_eq!(error.code(), "auth.user_disabled", "{error:?}");
            }
            let left = services
                .api_keys
                .list(&tenant, account.id, &PageRequest::first(10, Order::Desc))
                .await
                .unwrap();
            assert!(left.data.is_empty(), "vòng {round}: còn key trên tài khoản đã khoá");
            if let Ok(made) = made {
                let facts = crate::role::conditions::RequestFacts::new(None);
                let refused = services
                    .api_keys
                    .authenticate(&tenant, &made.secret, &facts)
                    .await
                    .unwrap_err();
                assert_eq!(refused.code(), "auth.invalid_api_key");
            }
        }
    })
    .await
    .unwrap();
}

/// Migration xuống rồi lên lại chạy được; key loại `service` của người thật thành `human`. Trước khi migration chạy,
/// key đó (nếu còn) cũng chỉ được tính là người.
#[tokio::test]
async fn migration_doi_key_service_cu_cua_nguoi_that() {
    TestDatabase::run(async |test| {
        use crate::api_key::entity::KeyRow;
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let boss = admin(&services).await;
        let made = services
            .api_keys
            .create(
                &tenant,
                &boss,
                NewApiKey { kind: ActorKind::Human, ..new_key(&["auth.users.read"]) },
            )
            .await
            .unwrap();
        // Dữ liệu như trước migration: key của người thật mang loại `service`.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<KeyRow>()
            .set(KeyRow::KIND, "service".to_owned())
            .filter(KeyRow::ID.eq(made.key.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let facts = crate::role::conditions::RequestFacts::new(None);
        let caller = services.api_keys.authenticate(&tenant, &made.secret, &facts).await.unwrap();
        assert_eq!(caller.actor_kind(), ActorKind::Human);

        let migrator = autoxide_kernel::unstable::migration::Migrator::new(vec![
            autoxide_kernel::migration::ModuleMigrations::new("auth", crate::migration::all()),
        ])
        .unwrap();
        // Lùi tới trước `m0003_service_accounts` (các migration sau nó lùi trước).
        // Số bước lùi tính từ danh sách: thêm migration mới không làm test này sai.
        let all = crate::migration::all();
        let at = all.iter().position(|step| step.name() == "m0003_service_accounts").unwrap();
        let reverted = migrator
            .down(&services.database, "auth", u32::try_from(all.len() - at).unwrap())
            .await
            .unwrap();
        assert_eq!(reverted.last().unwrap().name, "m0003_service_accounts");
        migrator.up(&services.database).await.unwrap();
        let row = tenant
            .db()
            .read_latest()
            .find::<KeyRow>()
            .filter(KeyRow::ID.eq(made.key.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ActorKind::of_key(&row.kind), ActorKind::Human);
        let user = services.users.get(&tenant, boss.user_id()).await.unwrap().unwrap();
        assert!(!user.service_account, "tài khoản đã có là người thật");
    })
    .await
    .unwrap();
}
