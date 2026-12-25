//! Test của lời mời.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_testkit::TestDatabase;

use super::{Accepter, InvitationJob, Invitations, NewInvitation, SEND_INVITATION};
use crate::role::RoleInput;
use crate::testing::{Services, last_token, services, take_jobs};
use crate::user::NewUser;

pub(crate) fn invitations(services: &Services) -> Invitations {
    Invitations {
        links: Default::default(),
        users: services.users.clone(),
        roles: services.roles.clone(),
        guardrails: crate::testing::guardrails(services),
        sessions: services.sessions.clone(),
        jobs: autoxide_kernel::job::JobQueue::new("auth"),
        mailer: services.mails.clone(),
        translations: autoxide_kernel::i18n::Translations::default(),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        tenants: autoxide_testkit::tenant_directory(
            &services.database,
            &crate::testing::manifest(),
        ),
        url: None,
        days: 7,
        entitlements: Default::default(),
        forms: Default::default(),
    }
}

pub(crate) async fn role(services: &Services, permissions: &[&str]) -> uuid::Uuid {
    let input = RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "helpdesk".to_owned(),
        description: String::new(),
        permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
        grants: Vec::new(),
    };
    services.roles.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

/// Quản trị viên thật (lúc nhận lời mời, quyền của người mời được đọc lại từ database).
pub(crate) async fn admin(services: &Services) -> Principal {
    let input = NewUser {
        email: format!("boss-{}@example.com", uuid::Uuid::now_v7()),
        name: "Boss".to_owned(),
        password: None,
    };
    let tenant = &services.tenant;
    let boss = services.users.create(tenant, Actor::system(), input).await.unwrap();
    crate::testing::grant_admin(tenant, boss.id).await;
    services.roles.principal(tenant, boss.id).await.unwrap()
}

pub(crate) fn invite(email: &str, role: uuid::Uuid) -> NewInvitation {
    NewInvitation {
        email: email.to_owned(),
        name: None,
        org_id: None,
        role_ids: vec![role],
        reference: None,
    }
}

/// Chạy job gửi mail mời như worker; trả token trong mail cuối.
pub(crate) async fn deliver(services: &Services, invitations: &Invitations) -> String {
    for payload in take_jobs(services, SEND_INVITATION).await {
        let job: InvitationJob = serde_json::from_str(&payload).unwrap();
        invitations.send(&services.tenant, &job).await.unwrap();
    }
    last_token(services)
}

/// tài khoản mới tạo từ lời mời không nhận mật khẩu đã lộ; lời mời vẫn dùng được.
#[tokio::test]
async fn nhan_loi_moi_chan_mat_khau_da_lo() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let role = role(&services, &["auth.users.read"]).await;
        let invitations = invitations(&services);
        let boss = admin(&services).await;
        let input = invite("new@example.com", role);
        invitations.create(tenant, Some(&boss), input, Language::En).await.unwrap();
        let token = deliver(&services, &invitations).await;
        let breached = Some("Password123456789".to_owned());
        let refused =
            invitations.accept(Some(tenant), &token, None, breached, Accepter::default()).await;
        let error = refused.err().unwrap();
        assert_eq!(error.code(), "validation_failed");
        assert_eq!(error.fields()[0].code, crate::password::COMMON_PASSWORD);
        let good = Some("a long and unusual passphrase".to_owned());
        let accepted =
            invitations.accept(Some(tenant), &token, None, good, Accepter::default()).await;
        assert!(accepted.unwrap().tokens.is_some());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chap_nhan_loi_moi_dong_thoi() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let role = role(&services, &["auth.users.read"]).await;
        let invitations = Arc::new(invitations(&services));
        let boss = admin(&services).await;
        invitations
            .create(&services.tenant, Some(&boss), invite("new@example.com", role), Language::En)
            .await
            .unwrap();
        let token = deliver(&services, &invitations).await;
        let mut tasks = Vec::new();
        for _ in 0..16 {
            let (invitations, tenant, token) =
                (invitations.clone(), services.tenant.clone(), token.clone());
            tasks.push(tokio::spawn(async move {
                invitations
                    .accept(Some(&tenant), &token, None, None, Accepter::default())
                    .await
                    .ok()
            }));
        }
        let mut accepted = Vec::new();
        for task in tasks {
            accepted.extend(task.await.unwrap());
        }
        assert_eq!(accepted.len(), 1, "một request thắng");
        assert!(accepted[0].tokens.is_some(), "tài khoản mới: đăng nhập luôn");
        let user =
            services.users.get(&services.tenant, accepted[0].user_id).await.unwrap().unwrap();
        assert!(user.email_verified_at.is_some(), "email được mời coi là đã xác minh");
        let principal = services.roles.principal(&services.tenant, user.id).await.unwrap();
        assert!(principal.allows("auth.users.read"));
    })
    .await
    .unwrap();
}

/// Thu hồi đúng lúc người được mời đang nhận: một trong hai thắng, không bao giờ cả hai. Trước đây
/// bên nhận ghi đè `revoked` thành `accepted` và vẫn nhận role (khoảng hở là lúc tạo tài khoản).
#[tokio::test]
async fn thu_hoi_dong_thoi_voi_nhan_loi_moi() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let role = role(&services, &["auth.users.read"]).await;
        let invitations = invitations(&services);
        let boss = admin(&services).await;
        for (index, _) in (0..3).enumerate() {
            let email = format!("race{index}@example.com");
            let row = invitations
                .create(tenant, Some(&boss), invite(&email, role), Language::En)
                .await
                .unwrap();
            let token = deliver(&services, &invitations).await;
            let (accepted, revoked) = tokio::join!(
                invitations.accept(Some(tenant), &token, None, None, Accepter::default()),
                invitations.revoke(tenant, &boss, row.id),
            );
            match (accepted, revoked) {
                (Ok(_), Err(error)) => assert_eq!(error.code(), "auth.invitation_not_pending"),
                (Err(error), Ok(revoked)) => {
                    assert_eq!(error.code(), "auth.invitation_invalid");
                    assert_eq!(revoked.status, "revoked");
                }
                (accepted, revoked) => {
                    panic!("both won: {:?} / {:?}", accepted.map(|a| a.user_id), revoked)
                }
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_moi_het_han_thu_hoi_gui_lai() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let role = role(&services, &[]).await;
        let invitations = invitations(&services);
        let boss = admin(&services).await;
        let row = invitations
            .create(tenant, Some(&boss), invite("a@example.com", role), Language::En)
            .await
            .unwrap();
        let first = deliver(&services, &invitations).await;
        invitations.resend(tenant, &boss, row.id, Language::En).await.unwrap();
        let second = deliver(&services, &invitations).await;
        assert_ne!(first, second);
        let old = invitations.accept(Some(tenant), &first, None, None, Accepter::default()).await;
        assert_eq!(old.err().unwrap().code(), "auth.invitation_invalid", "gửi lại thu hồi link cũ");
        let revoked = invitations.revoke(tenant, &boss, row.id).await.unwrap();
        assert_eq!(revoked.status, "revoked");
        let late = invitations.accept(Some(tenant), &second, None, None, Accepter::default()).await;
        assert_eq!(late.err().unwrap().code(), "auth.invitation_invalid");
        let resend = invitations.resend(tenant, &boss, row.id, Language::En).await;
        assert_eq!(resend.unwrap_err().code(), "auth.invitation_not_pending");

        // Hết hạn: không chấp nhận được.
        let other = invitations
            .create(tenant, Some(&boss), invite("b@example.com", role), Language::En)
            .await
            .unwrap();
        let token = deliver(&services, &invitations).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<super::InvitationRow>()
            .set(
                super::InvitationRow::EXPIRES_AT,
                Timestamp::now() - autoxide_kernel::time::Duration::from_mins(1),
            )
            .filter(super::InvitationRow::ID.eq(other.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let expired =
            invitations.accept(Some(tenant), &token, None, None, Accepter::default()).await;
        assert_eq!(expired.err().unwrap().code(), "auth.invitation_invalid");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_moi_khong_cap_duoc_quyen_minh_khong_co() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let powerful = role(&services, &["auth.users.manage"]).await;
        let invitations = invitations(&services);
        let inviter = Principal::new(uuid::Uuid::now_v7(), ["auth.invitations.manage".to_owned()])
            .in_tenant(tenant.id());
        let refused = invitations
            .create(tenant, Some(&inviter), invite("c@example.com", powerful), Language::En)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.role_beyond_you");
        assert_eq!(refused.fields()[0].code, "more_than_you_have");

        // Email đã có tài khoản: phải đăng nhập đúng tài khoản đó.
        let input =
            NewUser { email: "dan@example.com".to_owned(), name: "Dan".to_owned(), password: None };
        let dan = services.users.create(tenant, Actor::system(), input).await.unwrap();
        let boss = admin(&services).await;
        let existing = invite("dan@example.com", powerful);
        invitations.create(tenant, Some(&boss), existing, Language::En).await.unwrap();
        let token = deliver(&services, &invitations).await;
        let anonymous =
            invitations.accept(Some(tenant), &token, None, None, Accepter::default()).await;
        assert_eq!(anonymous.err().unwrap().code(), "auth.invitation_sign_in_required");
        let stranger = Principal::new(uuid::Uuid::now_v7(), []).in_tenant(tenant.id());
        let wrong = invitations
            .accept(
                Some(tenant),
                &token,
                None,
                None,
                Accepter { principal: Some(&stranger), ..Default::default() },
            )
            .await;
        assert_eq!(wrong.err().unwrap().code(), "auth.invitation_email_mismatch");
        let me = Principal::new(dan.id, []).in_tenant(tenant.id());
        let accepted = invitations
            .accept(
                Some(tenant),
                &token,
                None,
                None,
                Accepter { principal: Some(&me), ..Default::default() },
            )
            .await
            .unwrap();
        assert!(accepted.tokens.is_none(), "tài khoản có sẵn: không mở phiên mới");
        assert!(
            services.roles.principal(tenant, dan.id).await.unwrap().allows("auth.users.manage")
        );
    })
    .await
    .unwrap();
}

/// Người mời chỉ có quyền ở một nhánh không mời được ai (kể cả email của chính mình) với role
/// phủ cả khách; role cùng phạm vi nhánh thì mời và nhận bình thường.
#[tokio::test]
async fn nguoi_moi_o_nhanh_khong_cap_duoc_role_ca_khach() {
    use autoxide_kernel::access::Scope;
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        let branch = OrgId::from_uuid(uuid::Uuid::now_v7());
        OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let scoped = |name: &str, grants: &[(&str, Scope)]| RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: name.to_owned(),
            description: String::new(),
            permissions: Vec::new(),
            grants: grants.iter().map(|(p, s)| ((*p).to_owned(), *s)).collect(),
        };
        let lead_role = scoped(
            "branch-lead",
            &[("auth.invitations.manage", Scope::Subtree), ("notes.read", Scope::Subtree)],
        );
        let lead_role = services.roles.create(tenant, Actor::system(), lead_role).await.unwrap();
        let everywhere = role(&services, &["notes.read"]).await;
        let in_branch = scoped("branch-reader", &[("notes.read", Scope::Subtree)]);
        let in_branch = services.roles.create(tenant, Actor::system(), in_branch).await.unwrap();
        let input = NewUser {
            email: "lead@example.com".to_owned(),
            name: "Lead".to_owned(),
            password: None,
        };
        let lead = services.users.create(tenant, Actor::system(), input).await.unwrap();
        let boss = admin(&services).await;
        services
            .roles
            .set_memberships(tenant, &boss, lead.id, vec![(branch.as_uuid(), vec![lead_role.id])])
            .await
            .unwrap();
        let actor = services.roles.principal(tenant, lead.id).await.unwrap();
        let invitations = invitations(&services);
        let at_branch = |email: &str, role: uuid::Uuid| NewInvitation {
            org_id: Some(branch.as_uuid()),
            ..invite(email, role)
        };
        for email in ["lead@example.com", "other@example.com"] {
            let refused = invitations
                .create(tenant, Some(&actor), at_branch(email, everywhere), Language::En)
                .await
                .unwrap_err();
            assert_eq!(refused.code(), "auth.role_beyond_you", "{email}");
            assert_eq!(refused.fields()[0].code, "more_than_you_have", "{email}");
        }
        invitations
            .create(tenant, Some(&actor), at_branch("new@example.com", in_branch.id), Language::En)
            .await
            .unwrap();
        let token = deliver(&services, &invitations).await;
        let accepted = invitations
            .accept(Some(tenant), &token, None, None, Accepter::default())
            .await
            .unwrap();
        let joined = services.roles.principal(tenant, accepted.user_id).await.unwrap();
        assert!(joined.allows("notes.read"));
    })
    .await
    .unwrap();
}

/// Người mời mất quyền (bị gỡ role) trước khi lời mời được nhận: lời mời không còn hiệu lực.
#[tokio::test]
async fn nhan_loi_moi_kiem_lai_quyen_nguoi_moi() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let reader = role(&services, &["auth.users.read"]).await;
        let input = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "inviter".to_owned(),
            description: String::new(),
            permissions: vec!["auth.invitations.manage".to_owned(), "auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let inviter_role = services.roles.create(tenant, Actor::system(), input).await.unwrap();
        let input =
            NewUser { email: "hr@example.com".to_owned(), name: "HR".to_owned(), password: None };
        let hr = services.users.create(tenant, Actor::system(), input).await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let boss = admin(&services).await;
        services
            .roles
            .set_memberships(tenant, &boss, hr.id, vec![(root, vec![inviter_role.id])])
            .await
            .unwrap();
        let actor = services.roles.principal(tenant, hr.id).await.unwrap();
        let invitations = invitations(&services);
        invitations
            .create(tenant, Some(&actor), invite("late@example.com", reader), Language::En)
            .await
            .unwrap();
        let token = deliver(&services, &invitations).await;
        services.roles.set_memberships(tenant, &boss, hr.id, Vec::new()).await.unwrap();
        let refused =
            invitations.accept(Some(tenant), &token, None, None, Accepter::default()).await;
        assert_eq!(refused.err().unwrap().code(), "auth.invitation_invalid");
        assert!(
            services.users.find_by_email(tenant, "late@example.com").await.unwrap().is_none(),
            "không tạo tài khoản"
        );
    })
    .await
    .unwrap();
}

/// Như trên với bản sao đọc trễ (`freeze_reads`): quyền người mời đọc trong transaction nhận lời mời, không trên bản
/// đọc còn thấy role vừa bị gỡ.
#[tokio::test]
async fn nhan_loi_moi_kiem_quyen_nguoi_moi_tren_ban_moi_nhat() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let reader = role(&services, &["auth.users.read"]).await;
        let input = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "inviter".to_owned(),
            description: String::new(),
            permissions: vec!["auth.invitations.manage".to_owned(), "auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let inviter_role = services.roles.create(tenant, Actor::system(), input).await.unwrap();
        let input =
            NewUser { email: "hr@example.com".to_owned(), name: "HR".to_owned(), password: None };
        let hr = services.users.create(tenant, Actor::system(), input).await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let boss = admin(&services).await;
        services
            .roles
            .set_memberships(tenant, &boss, hr.id, vec![(root, vec![inviter_role.id])])
            .await
            .unwrap();
        let actor = services.roles.principal(tenant, hr.id).await.unwrap();
        let invitations = invitations(&services);
        invitations
            .create(tenant, Some(&actor), invite("late@example.com", reader), Language::En)
            .await
            .unwrap();
        let token = deliver(&services, &invitations).await;
        test.freeze_reads(&services.database).await.unwrap();
        services.roles.set_memberships(tenant, &boss, hr.id, Vec::new()).await.unwrap();
        let refused =
            invitations.accept(Some(tenant), &token, None, None, Accepter::default()).await;
        let refused = refused.err().unwrap();
        assert_eq!(refused.code(), "auth.invitation_invalid");
        assert_eq!(refused.reason(), Some("inviter_not_allowed"), "{refused:?}");
    })
    .await
    .unwrap();
}

/// Email người được mời là dữ liệu cá nhân — người quản lý lời mời thiếu
/// `auth.read_personal` thấy bản che (danh sách, thu hồi); tài khoản tạo từ lời mời không đặt tên hiển thị (không che)
/// bằng email đầy đủ.
#[tokio::test]
async fn loi_moi_che_email_va_ten_mac_dinh_khong_la_email() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let role = role(&services, &["auth.users.read"]).await;
        let invitations = invitations(&services);
        let boss = admin(&services).await;
        let made = invitations
            .create(tenant, Some(&boss), invite("grace.hopper@example.com", role), Language::En)
            .await
            .unwrap();
        let token = deliver(&services, &invitations).await;
        let mut named = invite("alan@example.com", role);
        named.name = Some("alan@example.com".to_owned());
        let other = invitations.create(tenant, Some(&boss), named, Language::En).await.unwrap();

        let page = autoxide_kernel::pagination::PageRequest::first(
            50,
            autoxide_kernel::pagination::Order::Desc,
        );
        let manager = Principal::new(uuid::Uuid::now_v7(), ["auth.invitations.manage".to_owned()]);
        let listed = invitations.list(tenant, &manager, None, &page).await.unwrap();
        let emails: Vec<&str> = listed.data.iter().map(|row| row.email.as_str()).collect();
        assert!(emails.contains(&"g•••@example.com"), "{emails:?}");
        assert!(!emails.iter().any(|email| email.contains("hopper")), "{emails:?}");
        let alan = listed.data.iter().find(|row| row.id == other.id).unwrap();
        assert_eq!(alan.name, "a•••@example.com", "a name that is an address masks like one");
        // Có `auth.read_personal`: thấy đủ.
        let reader = Principal::new(
            uuid::Uuid::now_v7(),
            ["auth.invitations.manage".to_owned(), "auth.read_personal".to_owned()],
        );
        let listed = invitations.list(tenant, &reader, None, &page).await.unwrap();
        assert!(listed.data.iter().any(|row| row.email == "grace.hopper@example.com"));
        let revoked = invitations.revoke(tenant, &manager, other.id).await.unwrap();
        assert_eq!(revoked.email, "a•••@example.com");

        // Nhận lời mời không nêu tên: tên hiển thị là phần trước `@`, không phải email đầy đủ.
        let good = Some("a long and unusual passphrase".to_owned());
        let accepted = invitations
            .accept(Some(tenant), &token, None, good, Accepter::default())
            .await
            .unwrap();
        let user = services.users.get(tenant, accepted.user_id).await.unwrap().unwrap();
        assert_eq!(user.email, made.email);
        assert_eq!(user.name, "grace.hopper");
    })
    .await
    .unwrap();
}

#[test]
fn ten_hien_thi_khong_bao_gio_la_email() {
    use crate::user::display_name;
    assert_eq!(display_name(Some(" Ada "), "ada@example.com"), "Ada");
    assert_eq!(display_name(Some("ada@example.com"), "ada@example.com"), "ada");
    assert_eq!(display_name(Some(""), "grace@example.com"), "grace");
    assert_eq!(display_name(None, "grace@example.com"), "grace");
}

/// Nhận lời mời chạy đồng thời với việc gỡ quyền người mời (`set_memberships` của người mời): hai bên lấy khoá theo thứ
/// tự chung (dòng người dùng, role toàn quyền), nên không deadlock và mỗi lượt ra một trong hai kết quả hợp lệ — nhận
/// trước khi gỡ (tài khoản có role), hay bị từ chối vì người mời mất quyền (không tạo tài khoản). Cả hai database.
#[tokio::test]
async fn nhan_loi_moi_dong_thoi_voi_go_quyen_nguoi_moi() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let reader = role(&services, &["auth.users.read"]).await;
        let input = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "inviter".to_owned(),
            description: String::new(),
            permissions: vec!["auth.invitations.manage".to_owned(), "auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let inviter_role = services.roles.create(tenant, Actor::system(), input).await.unwrap();
        let input =
            NewUser { email: "hr@example.com".to_owned(), name: "HR".to_owned(), password: None };
        let hr = services.users.create(tenant, Actor::system(), input).await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let boss = admin(&services).await;
        let invitations = invitations(&services);
        for index in 0..4 {
            services
                .roles
                .set_memberships(tenant, &boss, hr.id, vec![(root, vec![inviter_role.id])])
                .await
                .unwrap();
            let actor = services.roles.principal(tenant, hr.id).await.unwrap();
            let email = format!("race{index}@example.com");
            invitations
                .create(tenant, Some(&actor), invite(&email, reader), Language::En)
                .await
                .unwrap();
            let token = deliver(&services, &invitations).await;
            let (accepted, removed) = tokio::join!(
                invitations.accept(Some(tenant), &token, None, None, Accepter::default()),
                services.roles.set_memberships(tenant, &boss, hr.id, Vec::new()),
            );
            removed.unwrap();
            let created = services.users.find_by_email(tenant, &email).await.unwrap();
            match accepted {
                Ok(accepted) => {
                    let principal =
                        services.roles.principal(tenant, accepted.user_id).await.unwrap();
                    assert!(principal.allows("auth.users.read"));
                }
                Err(error) => {
                    assert_eq!(error.code(), "auth.invitation_invalid", "{error:?}");
                    assert_eq!(error.reason(), Some("inviter_not_allowed"), "{error:?}");
                    assert!(created.is_none(), "từ chối thì không tạo tài khoản");
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Tài khoản có sẵn nhận lời mời đồng thời với quản trị đổi membership của chính tài khoản đó: cả hai khoá dòng người
/// dùng trước rồi role toàn quyền, nên nối đuôi nhau, không deadlock; cả hai thành công. Cả hai database.
#[tokio::test]
async fn nhan_loi_moi_dong_thoi_voi_doi_membership_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let reader = role(&services, &["auth.users.read"]).await;
        let boss = admin(&services).await;
        let invitations = invitations(&services);
        for index in 0..4 {
            let email = format!("dan{index}@example.com");
            let input = NewUser { email: email.clone(), name: "Dan".to_owned(), password: None };
            let dan = services.users.create(tenant, Actor::system(), input).await.unwrap();
            invitations
                .create(tenant, Some(&boss), invite(&email, reader), Language::En)
                .await
                .unwrap();
            let token = deliver(&services, &invitations).await;
            let me = Principal::new(dan.id, []).in_tenant(tenant.id());
            let (accepted, changed) = tokio::join!(
                invitations.accept(
                    Some(tenant),
                    &token,
                    None,
                    None,
                    Accepter { principal: Some(&me), ..Default::default() },
                ),
                services.roles.set_memberships(tenant, &boss, dan.id, Vec::new()),
            );
            accepted.unwrap();
            changed.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Thư mời đi ngân sách thư thường (trong hạn mức gói của khách), không phải ngân sách thư tài khoản dành cho thư bảo
/// mật của chính chủ.
#[tokio::test]
async fn thu_moi_di_ngan_sach_thu_thuong() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let role = role(&services, &["auth.users.read"]).await;
        let invitations = invitations(&services);
        let boss = admin(&services).await;
        let input = invite("guest@example.com", role);
        invitations.create(tenant, Some(&boss), input, Language::En).await.unwrap();
        deliver(&services, &invitations).await;
        let sent = services.mails.sent();
        let mail = sent.last().unwrap();
        assert_eq!(mail.priority, autoxide_kernel::mail::MailPriority::Normal);
    })
    .await
    .unwrap();
}

/// Nút không còn hoạt động (lưu trữ, tạm dừng): không mời người vào đó được (`org_frozen`); mở lại thì mời được.
#[tokio::test]
async fn khong_moi_duoc_vao_nut_khong_con_hoat_dong() {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let branch = OrgId::from_uuid(uuid::Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, branch, false).await.unwrap();
        write.commit().await.unwrap();
        let role = role(&services, &["auth.users.read"]).await;
        let boss = admin(&services).await;
        let invitations = invitations(&services);
        let at_branch =
            || NewInvitation { org_id: Some(branch.as_uuid()), ..invite("new@example.com", role) };
        let refused =
            invitations.create(tenant, Some(&boss), at_branch(), Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "org_frozen");

        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, branch, true).await.unwrap();
        write.commit().await.unwrap();
        invitations.create(tenant, Some(&boss), at_branch(), Language::En).await.unwrap();
        let token = deliver(&services, &invitations).await;

        // Bản đọc trễ còn thấy nút hoạt động: lần kiểm trong transaction ghi vẫn chặn, cả lúc mời lẫn lúc nhận lời mời
        // gửi trước khi nút ngừng hoạt động.
        test.freeze_reads(&services.database).await.unwrap();
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, branch, false).await.unwrap();
        write.commit().await.unwrap();
        let other = NewInvitation { email: "other@example.com".to_owned(), ..at_branch() };
        let refused =
            invitations.create(tenant, Some(&boss), other, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "org_frozen");
        let refused = invitations
            .accept(Some(tenant), &token, None, None, Accepter::default())
            .await
            .err()
            .unwrap();
        assert_eq!(refused.code(), "org_frozen");
    })
    .await
    .unwrap();
}

/// Kiểm cấp role khi mời đọc bản vừa commit: role bị xoá sau khi bản đọc ngừng cập nhật (bản sao trễ vẫn thấy nó) thì
/// lời mời kèm role đó bị từ chối.
#[tokio::test]
async fn moi_doc_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let role = role(&services, &["auth.users.read"]).await;
        let boss = admin(&services).await;
        test.freeze_reads(&services.database).await.unwrap();
        services.roles.delete(tenant, Actor::system(), role).await.unwrap();
        let invitations = invitations(&services);
        let refused = invitations
            .create(tenant, Some(&boss), invite("late@example.com", role), Language::En)
            .await
            .unwrap_err();
        assert_eq!(refused.fields()[0].code, "unknown", "{refused:?}");
    })
    .await
    .unwrap();
}

/// Khách chỉ cho đăng nhập qua SSO: nhận lời mời tạo tài khoản KHÔNG mật khẩu (mật khẩu gửi kèm bị bỏ) và không mở
/// phiên — lời mời không thành cửa vượt SSO.
#[tokio::test]
async fn loi_moi_o_khach_chi_sso_khong_mo_phien_khong_dat_mat_khau() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let orgs = Arc::new(crate::registration_tests::OrgValues::default());
        orgs.set(tenant.id(), "auth.sso_only", serde_json::json!(true));
        let provided: Arc<dyn autoxide_organizations::api::OrgDirectory> = orgs.clone();
        let policy = crate::policy::TenantPolicy::new(Some(provided));
        let users = Arc::new(crate::user::UserService::new(
            crate::password::Passwords::new().with_policy(policy),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        ));
        let invitations = Invitations { users, ..invitations(&services) };
        let role = role(&services, &["auth.users.read"]).await;
        let boss = admin(&services).await;
        invitations
            .create(tenant, Some(&boss), invite("new@example.com", role), Language::En)
            .await
            .unwrap();
        let token = deliver(&services, &invitations).await;
        let password = Some("a long and unusual passphrase".to_owned());
        let accepted = invitations
            .accept(Some(tenant), &token, None, password, Accepter::default())
            .await
            .unwrap();
        assert!(accepted.tokens.is_none(), "no session through an invitation under sso_only");
        let user = services.users.find_by_email(tenant, "new@example.com").await.unwrap().unwrap();
        let login = services
            .sessions
            .login(tenant, "new@example.com", "a long and unusual passphrase", None)
            .await;
        assert_eq!(
            login.err().unwrap().code(),
            "auth.invalid_credentials",
            "no password was stored"
        );
        assert_eq!(user.id, accepted.user_id);
    })
    .await
    .unwrap();
}

/// Job gửi thư mời đọc bản vừa commit (bản sao đọc còn trễ thì thư vẫn đi), và lỗi database thì job hỏng để hàng đợi thử lại
/// chứ không coi là xong; lời mời không còn thì xong việc.
#[tokio::test]
async fn job_gui_thu_moi_khong_bo_sot() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let role = role(&services, &["auth.users.read"]).await;
        let invitations = invitations(&services);
        let boss = admin(&services).await;
        test.freeze_reads(&services.database).await.unwrap();
        let invited = invite("late@example.com", role);
        invitations.create(tenant, Some(&boss), invited, Language::En).await.unwrap();
        let payload = take_jobs(&services, SEND_INVITATION).await.remove(0);
        let job: InvitationJob = serde_json::from_str(&payload).unwrap();
        invitations.send(tenant, &job).await.unwrap();
        let token = last_token(&services);
        services.mails.clear();

        let rename = async |from: &str, to: &str| {
            let write = autoxide_testkit::all_tenants(&services.database).begin_write().await;
            let write = write.unwrap();
            write.sql(&format!("ALTER TABLE {from} RENAME TO {to}")).execute().await.unwrap();
            write.commit().await.unwrap();
        };
        rename("auth_invitation", "auth_invitation_away").await;
        assert!(invitations.send(tenant, &job).await.is_err());
        let hidden = invitations.accept(Some(tenant), &token, None, None, Accepter::default());
        assert_ne!(hidden.await.err().unwrap().code(), "auth.invitation_invalid");
        rename("auth_invitation_away", "auth_invitation").await;
        let unknown =
            InvitationJob { invitation_id: uuid::Uuid::now_v7(), language: "en".to_owned() };
        invitations.send(tenant, &unknown).await.unwrap();
        assert!(services.mails.sent().is_empty());
        // Nhận ngay sau khi mời, khi bản sao đọc chưa thấy lời mời.
        invitations.accept(Some(tenant), &token, None, None, Accepter::default()).await.unwrap();
    })
    .await
    .unwrap();
}
