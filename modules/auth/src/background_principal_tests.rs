//! Quyền của việc chạy thay người dùng ngoài request (`Authenticator::principal_of` / `acting_principal_of`: job nền,
//! luật tự động) đọc bản vừa commit, không đọc bản sao có thể trễ: khoá tài khoản hay gỡ role ngay trước lần chạy có
//! hiệu lực ở chính lần chạy đó. Bản đọc của app bị đóng băng (`freeze_reads`) như bản sao ngừng sao chép; chạy trên cả
//! SQLite và Postgres.

use autoxide_kernel::unstable::access::Authenticator;
use autoxide_testkit::TestDatabase;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app};
use crate::role::entity::UserRoleRow;

#[tokio::test]
async fn viec_chay_nen_thay_khoa_va_go_role_ngay_ca_khi_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let account = |email: &str| NewAccount {
            email: email.to_owned(),
            name: email.to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let users = services.users.as_ref();
        let ada =
            Accounts::create(users, &services.tenant, account("root@example.com")).await.unwrap();
        let bob =
            Accounts::create(users, &services.tenant, account("bob@example.com")).await.unwrap();
        // Khách của app: đọc qua database của app, cái bị đóng băng bên dưới.
        let tenant = app.default_tenant();
        let authenticator = app.modules().api::<dyn Authenticator>().unwrap();
        assert!(authenticator.principal_of(&tenant, ada.id).await.unwrap().is_some());
        assert!(
            authenticator
                .principal_of(&tenant, bob.id)
                .await
                .unwrap()
                .unwrap()
                .allows("auth.users.read")
        );

        test.freeze_reads(app.database()).await.unwrap();
        // Ghi sau khi đóng băng: bản đọc (`read()`) không thấy, bản vừa commit thấy.
        crate::user::entity_for_tests::disable(&services.tenant, ada.id).await;
        let write = services.tenant.db().begin_write().await.unwrap();
        write.delete::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(bob.id)).exec().await.unwrap();
        write.commit().await.unwrap();
        // Bản đọc đúng là trễ: đường nóng của request (`read()`) còn thấy Ada đang hoạt động.
        let (stale, _) = services.roles.user_principal(&tenant, ada.id).await.unwrap().unwrap();
        assert!(stale.is_active(), "bản đọc phải còn là bản trước khi khoá");

        assert!(
            authenticator.principal_of(&tenant, ada.id).await.unwrap().is_none(),
            "tài khoản vừa khoá: job không được chạy bằng quyền của nó"
        );
        assert!(authenticator.acting_principal_of(&tenant, ada.id).await.unwrap().is_none());
        let bob_now = authenticator.principal_of(&tenant, bob.id).await.unwrap().unwrap();
        assert!(!bob_now.allows("auth.users.read"), "role vừa gỡ: hết quyền ngay");
        let bob_acting = authenticator.acting_principal_of(&tenant, bob.id).await.unwrap().unwrap();
        assert!(!bob_acting.allows("auth.users.read"));
    })
    .await
    .unwrap();
}
