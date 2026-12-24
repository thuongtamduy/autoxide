//! Trait `api` mà module khác dùng để quyết định ngay (gửi thư / SMS, ai nhận thông báo của nền tảng) đọc bản vừa
//! commit, không bản sao trễ: tài khoản vừa khoá, số vừa gỡ, người vừa mất role admin thì bên gọi thấy ngay. Bản đọc
//! bị đóng băng bằng `TestDatabase::freeze_reads`. SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_testkit::TestDatabase;

use crate::api::{TenantAdmins as _, Users as _, VerifiedPhones as _};
use crate::user::{NewUser, UserChanges};

/// Không nêu đã thấy bản nào.
const MISSING: autoxide_kernel::unstable::version::Precondition =
    autoxide_kernel::unstable::version::Precondition::Missing;

const NUMBER: &str = "+84912345678";

#[tokio::test]
async fn users_admins_va_so_dien_thoai_doc_ban_moi_nhat() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let new = |email: &str| NewUser {
            email: email.to_owned(),
            name: "Someone".to_owned(),
            password: Some("correct horse battery staple".to_owned()),
        };
        let ada = services
            .users
            .create(tenant, Actor::system(), new("ada@example.com"))
            .await
            .unwrap()
            .id;
        let bob = services
            .users
            .create(tenant, Actor::system(), new("bob@example.com"))
            .await
            .unwrap()
            .id;
        crate::testing::grant_admin(tenant, bob).await;
        // Một quản trị viên khác ở lại: bỏ được role của Bob (không phải quản trị viên cuối cùng).
        let carol = services
            .users
            .create(tenant, Actor::system(), new("carol@example.com"))
            .await
            .unwrap()
            .id;
        crate::testing::grant_admin(tenant, carol).await;
        let phones = crate::testing::phone_service(
            &services,
            Some(Arc::new(autoxide_testkit::FakeSmsSender::new())),
            None,
        );
        phones.set_verified(tenant, Actor::system(), ada, NUMBER, MISSING).await.unwrap();
        assert!(services.users.admins(tenant).await.unwrap().iter().any(|user| user.id == bob));

        // Từ đây bản đọc (`read()`) dừng ở trạng thái này; mọi thay đổi sau chỉ thấy qua bản mới nhất.
        test.freeze_reads(&services.database).await.unwrap();
        let lock = UserChanges { disabled: Some(true), ..Default::default() };
        services.users.update(tenant, Actor::system(), ada, lock, None).await.unwrap();
        phones.remove(tenant, Actor::system(), ada, "user", MISSING).await.unwrap();
        services.roles.set_user_roles(tenant, Actor::system(), bob, Vec::new()).await.unwrap();

        // Bản sao trễ thật: đường đọc thường (`read()`) vẫn thấy tài khoản còn hoạt động.
        assert!(services.users.get(tenant, ada).await.unwrap().unwrap().is_active());
        let found = services.users.find(tenant, ada).await.unwrap().unwrap();
        assert!(!found.is_active(), "tài khoản vừa khoá");
        assert!(phones.verified_phone(tenant, ada).await.unwrap().is_none(), "số vừa gỡ");
        assert!(
            !services.users.admins(tenant).await.unwrap().iter().any(|user| user.id == bob),
            "người vừa mất role admin"
        );
    })
    .await
    .unwrap();
}
