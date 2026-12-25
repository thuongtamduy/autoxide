//! Xoá tài khoản (nhân sự hay người dùng cuối) dọn cả các bảng của `auth` không có foreign key: lời mời mang email của
//! người đó kèm token, mã đồng ý "xem như"; phiên "xem như" liên quan kết thúc. Không chạm dữ liệu của người khác, kể cả
//! khi tài khoản bị xoá chỉ TỰ KHAI email của họ. Cả SQLite và Postgres.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_kernel::unstable::tokens::OneTimeTokens;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::invitation::InvitationRow;
use crate::testing::Services;
use crate::user::NewUser;
use crate::view_as::{ViewAsConsentRow, ViewAsSessionRow};

/// Lời mời tới `email` (đã nhận bởi `accepted`, hay còn chờ kèm một token); trả ID.
async fn invite(tenant: &TenantContext, email: &str, accepted: Option<Uuid>) -> Uuid {
    let (id, now) = (Uuid::now_v7(), Timestamp::now());
    let transaction = tenant.db().begin_write().await.unwrap();
    let row = InvitationRow {
        tenant_id: TenantKey::new(tenant.id()),
        id,
        email: email.to_owned(),
        name: "Someone".to_owned(),
        org_id: tenant.id().as_uuid(),
        role_ids: "[]".to_owned(),
        reference: None,
        invited_by: None,
        status: if accepted.is_some() { "accepted" } else { "pending" }.to_owned(),
        expires_at: now + Duration::from_days(7),
        accepted_user_id: accepted,
        created_at: now,
        updated_at: now,
    };
    transaction.insert(row).exec().await.unwrap();
    let ttl = Duration::from_days(7);
    let tokens = OneTimeTokens::new("auth");
    tokens.issue(&transaction, tenant, "invitation", &id.to_string(), None, ttl).await.unwrap();
    transaction.commit().await.unwrap();
    id
}

/// Phiên "xem như" đang mở: `actor` xem `target`; trả ID.
async fn viewing(tenant: &TenantContext, actor: Uuid, target: Uuid) -> Uuid {
    let (id, now) = (Uuid::now_v7(), Timestamp::now());
    let transaction = tenant.db().begin_write().await.unwrap();
    let row = ViewAsSessionRow {
        tenant_id: TenantKey::new(tenant.id()),
        id,
        actor_id: actor,
        actor_tenant_id: tenant.id().as_uuid(),
        actor_session_id: Uuid::now_v7(),
        target_id: target,
        target_realm: "staff".to_owned(),
        support_grant_id: None,
        expires_at: now + Duration::from_mins(30),
        ended_at: None,
        ended_by: None,
        created_at: now,
    };
    transaction.insert(row).exec().await.unwrap();
    transaction.commit().await.unwrap();
    id
}

async fn consent(tenant: &TenantContext, user: Uuid, used: bool) {
    let now = Timestamp::now();
    let transaction = tenant.db().begin_write().await.unwrap();
    let row = ViewAsConsentRow {
        tenant_id: TenantKey::new(tenant.id()),
        id: Uuid::now_v7(),
        user_id: user,
        code_hash: "hash".to_owned(),
        failures: 0,
        expires_at: now + Duration::from_mins(30),
        used_at: used.then_some(now),
        created_at: now,
    };
    transaction.insert(row).exec().await.unwrap();
    transaction.commit().await.unwrap();
}

/// Lời mời còn lại của khách, và ID lời mời còn token.
async fn invitations(tenant: &TenantContext) -> (Vec<Uuid>, Vec<String>) {
    let read = tenant.db().read_latest();
    let mut rows: Vec<Uuid> =
        read.find::<InvitationRow>().all().await.unwrap().into_iter().map(|row| row.id).collect();
    rows.sort();
    let sql = "SELECT subject FROM auth_tokens WHERE tenant_id = :tenant AND purpose = 'invitation' \
               ORDER BY subject";
    let tokens: Vec<(String,)> = read.sql(sql).all().await.unwrap();
    (rows, tokens.into_iter().map(|(subject,)| subject).collect())
}

async fn account(services: &Services, tenant: &TenantContext, email: &str, end_user: bool) -> Uuid {
    let input = NewUser { email: email.to_owned(), name: "Ann".to_owned(), password: None };
    let created = if end_user {
        services.users.create_end_user(tenant, Actor::system(), input).await
    } else {
        services.users.create(tenant, Actor::system(), input).await
    };
    created.unwrap().id
}

#[tokio::test]
async fn xoa_tai_khoan_don_loi_moi_va_xem_nhu() {
    for end_user in [true, false] {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = &services.tenant;
            let elsewhere = TenantContext::new(
                TenantId::from_uuid(Uuid::now_v7()),
                "shop-b",
                "Shop B",
                TenantStatus::Active,
                MAIN_PLACEMENT,
                services.database.clone(),
            );
            let ann = account(&services, tenant, "ann@example.com", end_user).await;
            crate::user::entity_for_tests::verify_email(tenant, ann).await;
            let bob = account(&services, tenant, "bob@example.com", false).await;

            invite(tenant, "ann@example.com", None).await;
            // Nhận bằng địa chỉ cũ, sau đó đổi email.
            invite(tenant, "ann.old@example.com", Some(ann)).await;
            let kept = invite(tenant, "bob@example.com", None).await;
            let theirs = invite(&elsewhere, "ann@example.com", None).await;
            consent(tenant, ann, true).await;
            consent(tenant, bob, false).await;
            let ended = [viewing(tenant, bob, ann).await, viewing(tenant, ann, bob).await];
            let other = viewing(tenant, bob, Uuid::now_v7()).await;

            services.users.delete(tenant, Actor::user(ann), ann).await.unwrap();

            assert_eq!(invitations(tenant).await, (vec![kept], vec![kept.to_string()]));
            assert_eq!(invitations(&elsewhere).await, (vec![theirs], vec![theirs.to_string()]));
            let read = tenant.db().read_latest();
            let consents = read.find::<ViewAsConsentRow>().all().await.unwrap();
            assert_eq!(consents.iter().map(|row| row.user_id).collect::<Vec<_>>(), [bob]);
            for row in read.find::<ViewAsSessionRow>().all().await.unwrap() {
                let by = ended.contains(&row.id).then_some("revoked");
                assert_eq!((row.ended_by.as_deref(), row.ended_at.is_some()), (by, by.is_some()));
                assert!(by.is_some() || row.id == other);
            }
            let sql = "SELECT payload FROM auth_events WHERE tenant_id = :tenant \
                       AND name = 'auth.view_as_ended'";
            let events: Vec<(String,)> = read.sql(sql).all().await.unwrap();
            assert_eq!(events.len(), 2, "{events:?}");
        })
        .await
        .unwrap();
    }
}

/// Email chưa xác minh chỉ là lời khai: đăng ký bằng email của người khác rồi tự xoá không làm mất lời mời của họ.
#[tokio::test]
async fn email_chua_xac_minh_khong_xoa_loi_moi_cua_nguoi_khac() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let kept = invite(tenant, "victim@example.com", None).await;
        let claimed = account(&services, tenant, "victim@example.com", true).await;
        services.users.delete(tenant, Actor::user(claimed), claimed).await.unwrap();
        assert_eq!(invitations(tenant).await, (vec![kept], vec![kept.to_string()]));
    })
    .await
    .unwrap();
}

/// Dấu tài khoản khẩn cấp, lịch sử kích hoạt role (kèm lý do gõ tay) và client OAuth đã duyệt đi cùng tài khoản; của người
/// khác thì ở lại.
#[tokio::test]
async fn xoa_tai_khoan_don_dau_khan_cap_kich_hoat_va_oauth() {
    use crate::oauth::entity::{GrantRow, RevokedTokenRow};
    use crate::role::activation::ActivationRow;
    use crate::role::emergency::EmergencyRow;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let ann = account(&services, tenant, "ann@example.com", false).await;
        let bob = account(&services, tenant, "bob@example.com", false).await;
        let now = Timestamp::now();
        let key = TenantKey::new(tenant.id());
        let write = tenant.db().begin_write().await.unwrap();
        for user_id in [ann, bob] {
            let mark = EmergencyRow {
                id: Uuid::now_v7(),
                tenant_id: key,
                user_id,
                created_by: None,
                created_at: now,
            };
            write.insert(mark).exec().await.unwrap();
            for status in ["ended", "active"] {
                let activation = ActivationRow {
                    id: Uuid::now_v7(),
                    tenant_id: key,
                    user_id,
                    role_id: Uuid::now_v7(),
                    org_id: tenant.id().as_uuid(),
                    reason: "Ann's ticket".to_owned(),
                    minutes: 30,
                    status: status.to_owned(),
                    approval_id: None,
                    decided_by: None,
                    starts_at: Some(now),
                    expires_at: Some(now + Duration::from_mins(30)),
                    ended_at: None,
                    created_at: now,
                };
                write.insert(activation).exec().await.unwrap();
            }
            for revoked_at in [None, Some(now)] {
                let grant = GrantRow {
                    tenant_id: key,
                    id: Uuid::now_v7(),
                    user_id,
                    client_id: "client".to_owned(),
                    client_name: "Client".to_owned(),
                    registration: "dynamic".to_owned(),
                    redirect_uri: "https://app.example.com".to_owned(),
                    resource: "https://api.example.com".to_owned(),
                    code_challenge: "x".to_owned(),
                    scope: String::new(),
                    created_at: now,
                    expires_at: now + Duration::from_days(1),
                    last_used_at: None,
                    revoked_at,
                    parent_grant_id: None,
                    actor_name: None,
                };
                let trace = RevokedTokenRow {
                    tenant_id: key,
                    id: Uuid::now_v7(),
                    grant_id: grant.id,
                    token_hash: grant.id.to_string(),
                    used: true,
                    expires_at: now + Duration::from_days(1),
                };
                write.insert(grant).exec().await.unwrap();
                write.insert(trace).exec().await.unwrap();
            }
        }
        write.commit().await.unwrap();

        services.users.delete(tenant, Actor::system(), ann).await.unwrap();

        let read = tenant.db().read_latest();
        let owners: Vec<Uuid> = read
            .find::<EmergencyRow>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.user_id)
            .chain(read.find::<ActivationRow>().all().await.unwrap().into_iter().map(|r| r.user_id))
            .chain(read.find::<GrantRow>().all().await.unwrap().into_iter().map(|r| r.user_id))
            .collect();
        assert_eq!(owners, [bob; 5]);
        assert_eq!(read.find::<RevokedTokenRow>().count().await.unwrap(), 2);
    })
    .await
    .unwrap();
}

/// Đánh dấu tài khoản khẩn cấp và xoá chính tài khoản đó cùng lúc: ai xong trước cũng không để lại dấu của người đã xoá.
#[tokio::test]
async fn danh_dau_khan_cap_va_xoa_cung_luc_khong_de_lai_dau() {
    use crate::role::emergency::EmergencyRow;
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::unstable::access::StepUp;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let boss = account(&services, tenant, "boss@example.com", false).await;
        crate::testing::grant_admin(tenant, boss).await;
        let fresh = StepUp::new(Some(Timestamp::now()), Duration::from_mins(15));
        let boss =
            Principal::with_all_permissions(boss).with_session(Uuid::now_v7()).with_step_up(fresh);
        for round in 0..4 {
            let ann = account(&services, tenant, &format!("ann{round}@example.com"), false).await;
            crate::testing::grant_admin(tenant, ann).await;
            let (marked, deleted) = tokio::join!(
                services.roles.set_emergency(tenant, &boss, ann, true),
                services.users.delete(tenant, Actor::system(), ann),
            );
            deleted.unwrap();
            if let Err(error) = marked {
                assert_eq!(error.code(), "auth.user_not_found");
            }
            let left = tenant.db().read_latest().find::<EmergencyRow>().all().await.unwrap();
            assert!(left.is_empty(), "{left:?}");
        }
    })
    .await
    .unwrap();
}
