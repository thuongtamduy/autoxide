//! Ai nhận mail thật của sandbox (`StaffRecipients::allowed`): chỉ email đã xác minh của nhân viên khách gốc, tài
//! khoản không khoá, đang giữ role có uỷ quyền còn hiệu lực vào đúng sandbox đó. Quyết định đọc bản vừa commit
//! (`read_latest()`): bản sao đọc trễ (`TestDatabase::freeze_reads`) không làm thư lọt ra sau khi thu quyền, cũng
//! không giữ thư của người vừa được cấp. Chạy trên SQLite và Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, TenantId, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::sandbox::SandboxRecipients as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::delegation::DelegationRow;
use crate::role::RoleInput;
use crate::sandbox::StaffRecipients;
use crate::testing::Services;
use crate::user::NewUser;
use crate::user::entity::UserRow;
use crate::user::entity_for_tests::{disable, verify_email};

const PASSWORD: &str = "correct horse battery staple";

fn role(name: &str) -> RoleInput {
    RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: name.to_owned(),
        description: String::new(),
        permissions: Vec::new(),
        grants: Vec::new(),
    }
}

/// Sandbox của khách mặc định (khách gốc), cùng database.
fn sandbox_of(services: &Services) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::now_v7()),
        "sandbox",
        "Sandbox",
        TenantStatus::Active,
        MAIN_PLACEMENT,
        services.database.clone(),
    )
    .with_sandbox_of(services.tenant.id(), None)
}

fn recipients(services: &Services) -> StaffRecipients {
    StaffRecipients {
        tenants: autoxide_testkit::tenant_directory(
            &services.database,
            &crate::testing::manifest(),
        ),
    }
}

/// Nhân viên của khách gốc, email đã xác minh, giữ role `role_id`.
async fn staff(services: &Services, email: &str, role_id: Uuid) -> Uuid {
    let tenant = &services.tenant;
    let input = NewUser {
        email: email.to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let id = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
    verify_email(tenant, id).await;
    services.roles.set_user_roles(tenant, Actor::system(), id, vec![role_id]).await.unwrap();
    id
}

/// Uỷ quyền role `role_id` của khách gốc vào `sandbox`.
async fn delegate(
    services: &Services,
    sandbox: &TenantContext,
    role_id: Uuid,
    expires_at: Option<Timestamp>,
) -> Uuid {
    let source = &services.tenant;
    let id = Uuid::now_v7();
    let row = DelegationRow {
        tenant_id: TenantKey::new(source.id()),
        id,
        child_tenant_id: sandbox.id().as_uuid(),
        role_id,
        org_id: root_of(sandbox.id()).as_uuid(),
        reason: "Sandbox access".to_owned(),
        granted_by: None,
        expires_at,
        revoked_at: None,
        revoked_by: None,
        created_at: Timestamp::now(),
    };
    let transaction = source.db().begin_write().await.unwrap();
    transaction.insert(row).exec().await.unwrap();
    transaction.commit().await.unwrap();
    id
}

async fn revoke(services: &Services, delegation: Uuid) {
    let transaction = services.tenant.db().begin_write().await.unwrap();
    transaction
        .update::<DelegationRow>()
        .set(DelegationRow::REVOKED_AT, Some(Timestamp::now()))
        .filter(DelegationRow::ID.eq(delegation))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn enable(tenant: &TenantContext, id: Uuid) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<UserRow>()
        .set(UserRow::DISABLED_AT, None::<Timestamp>)
        .filter(UserRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Mỗi điều kiện thiếu một là thư không rời sandbox: email chưa xác minh, tài khoản khoá, không giữ role được
/// uỷ quyền, uỷ quyền hết hạn / bị thu hồi / vào sandbox khác, tài khoản cuối dùng (`end_user`), khách không phải
/// sandbox. Địa chỉ so sau khi chuẩn hoá (chữ hoa vẫn khớp).
#[tokio::test]
async fn chi_nhan_vien_du_dieu_kien_nhan_mail_that() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let source = &services.tenant;
        let sandbox = sandbox_of(&services);
        let recipients = recipients(&services);
        let tester = services.roles.create(source, Actor::system(), role("tester")).await.unwrap();
        let other = services.roles.create(source, Actor::system(), role("other")).await.unwrap();
        let ada = staff(&services, "ada@example.com", tester.id).await;
        let allowed = async |email: &str| recipients.allowed(&sandbox, email).await.unwrap();

        // Chưa có uỷ quyền nào vào sandbox: không ai nhận thật.
        assert!(!allowed("ada@example.com").await);
        let delegation = delegate(&services, &sandbox, tester.id, None).await;
        assert!(allowed("ada@example.com").await);
        assert!(allowed("ADA@Example.com").await, "so địa chỉ đã chuẩn hoá");
        assert!(!allowed("nobody@example.com").await);

        // Email chưa xác minh.
        let input = NewUser {
            email: "fresh@example.com".to_owned(),
            name: "Fresh".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let fresh = services.users.create(source, Actor::system(), input).await.unwrap().id;
        services
            .roles
            .set_user_roles(source, Actor::system(), fresh, vec![tester.id])
            .await
            .unwrap();
        assert!(!allowed("fresh@example.com").await);

        // Giữ role khác, không được uỷ quyền.
        staff(&services, "bob@example.com", other.id).await;
        assert!(!allowed("bob@example.com").await);

        // Tài khoản cuối dùng (realm `end_user`) cùng email: không phải nhân viên.
        let transaction = source.db().begin_write().await.unwrap();
        transaction
            .update::<UserRow>()
            .set(UserRow::REALM, "end_user".to_owned())
            .filter(UserRow::ID.eq(fresh))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        verify_email(source, fresh).await;
        assert!(!allowed("fresh@example.com").await);

        // Tài khoản bị khoá.
        disable(source, ada).await;
        assert!(!allowed("ada@example.com").await);
        enable(source, ada).await;
        assert!(allowed("ada@example.com").await);

        // Uỷ quyền bị thu hồi.
        revoke(&services, delegation).await;
        assert!(!allowed("ada@example.com").await);

        // Uỷ quyền đã hết hạn; còn hạn thì được.
        let past = Timestamp::now() - Duration::from_mins(1);
        delegate(&services, &sandbox, tester.id, Some(past)).await;
        assert!(!allowed("ada@example.com").await);
        let future = Timestamp::now() + Duration::from_mins(60);
        delegate(&services, &sandbox, tester.id, Some(future)).await;
        assert!(allowed("ada@example.com").await);

        // Uỷ quyền vào sandbox khác không mở sandbox này.
        let elsewhere = sandbox_of(&services);
        assert!(!recipients.allowed(&elsewhere, "ada@example.com").await.unwrap());

        // Khách thật (không phải sandbox): không bao giờ "được nhận thật" qua đường này.
        assert!(!recipients.allowed(source, "ada@example.com").await.unwrap());
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ: mọi thay đổi sau khi đóng băng (thu role, khoá tài khoản, thu uỷ quyền, cấp cho người mới) đổi
/// quyết định ngay. Nếu `allowed` hay `holds_any_role` đọc `read()`, thư vẫn tới người vừa bị thu quyền.
#[tokio::test]
async fn quyet_dinh_doc_ban_moi_nhat_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let source = &services.tenant;
        let sandbox = sandbox_of(&services);
        let recipients = recipients(&services);
        let tester = services.roles.create(source, Actor::system(), role("tester")).await.unwrap();
        let ada = staff(&services, "ada@example.com", tester.id).await;
        let delegation = delegate(&services, &sandbox, tester.id, None).await;
        let allowed = async |email: &str| recipients.allowed(&sandbox, email).await.unwrap();
        assert!(allowed("ada@example.com").await);

        test.freeze_reads(&services.database).await.unwrap();

        // Thu role (bảng `auth_user_role`, đọc trong `holds_any_role`).
        services.roles.set_user_roles(source, Actor::system(), ada, Vec::new()).await.unwrap();
        assert!(!allowed("ada@example.com").await, "role vừa thu");
        services.roles.set_user_roles(source, Actor::system(), ada, vec![tester.id]).await.unwrap();
        assert!(allowed("ada@example.com").await);

        // Khoá tài khoản (bảng `auth_user`).
        disable(source, ada).await;
        assert!(!allowed("ada@example.com").await, "tài khoản vừa khoá");
        enable(source, ada).await;

        // Người được cấp sau khi đóng băng: bản sao trễ chưa có tài khoản này.
        staff(&services, "late@example.com", tester.id).await;
        assert!(allowed("late@example.com").await, "người vừa được cấp");

        // Thu uỷ quyền (bảng `auth_delegation`).
        revoke(&services, delegation).await;
        assert!(!allowed("ada@example.com").await, "uỷ quyền vừa thu");
        assert!(!allowed("late@example.com").await);
    })
    .await
    .unwrap();
}
