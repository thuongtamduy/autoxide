//! Role `admin` đòi MFA: mọi đường làm mất yếu tố thứ hai của quản trị viên hợp lệ CUỐI CÙNG (đang hoạt động, membership
//! không điều kiện, có yếu tố thứ hai) bị từ chối, kể cả khi còn quản trị viên khác chưa bật MFA — không thì mọi quản trị
//! viên mất quyền cùng lúc. Chạy đồng thời với nhau hay với lệnh bật `requires_mfa` cũng vậy. Còn người hợp lệ khác, hay
//! role `admin` không đòi MFA, thì như thường; người vận hành (CLI) luôn gỡ được. Cả SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::api::AccountRecovery as _;
use crate::http::test_support::{PASSWORD, app, call};
use crate::mfa::service::tests::code_at;
use crate::role::activation::ActivationRuleRow;
use crate::role::conditions::Conditions;
use crate::role::entity::RoleRow;
use crate::role::{MembershipWrite, Role, RoleInput};
use crate::testing::{Services, confirmed_totp, passkey, person};
use crate::user::UserChanges;

const NEEDED: &str = "auth.admin_needs_second_factor";
const SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
const NEW_PASSWORD: &str = "violet harbor lantern gravel 2026";

/// Một cách làm quản trị viên thôi hợp lệ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    SelfTotp,
    AdminTotp,
    SelfPasskey,
    AdminPasskey,
    AdminAllPasskeys,
    PasswordRevokingAll,
    Disable,
    Delete,
    TakeRole,
    TakeMembership,
    Conditions,
    Eligible,
    GiveBan,
    BanInHeldRole,
}

const WAYS: [Way; 14] = [
    Way::SelfTotp,
    Way::AdminTotp,
    Way::SelfPasskey,
    Way::AdminPasskey,
    Way::AdminAllPasskeys,
    Way::PasswordRevokingAll,
    Way::Disable,
    Way::Delete,
    Way::TakeRole,
    Way::TakeMembership,
    Way::Conditions,
    Way::Eligible,
    Way::GiveBan,
    Way::BanInHeldRole,
];

impl Way {
    /// Yếu tố thứ hai người đó có trước khi thử là passkey (không TOTP).
    fn by_passkey(self) -> bool {
        matches!(
            self,
            Way::SelfPasskey | Way::AdminPasskey | Way::AdminAllPasskeys | Way::PasswordRevokingAll
        )
    }
}

fn role_input(name: &str, denies: &[&str]) -> RoleInput {
    RoleInput {
        name: name.to_owned(),
        description: String::new(),
        permissions: Vec::new(),
        grants: Vec::new(),
        denies: denies.iter().map(|name| (*name).to_owned()).collect(),
        requires_mfa: false,
    }
}

/// Khách mặc định có role `admin` đòi MFA (`strict`) và một quản trị viên chưa bật MFA (người còn lại sau khi người hợp lệ
/// cuối cùng mất yếu tố thứ hai: `auth.last_admin` không chặn).
struct Office {
    services: Services,
    tenant: TenantContext,
    admin: Role,
    /// Role trống đang giữ kèm, và role có permission cấm.
    plain: Uuid,
    barred: Uuid,
    spare: Uuid,
}

impl Office {
    async fn open(test: &TestDatabase, strict: bool) -> Office {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let plain = role_input("plain", &[]);
        let plain = services.roles.create(&tenant, Actor::system(), plain).await.unwrap().id;
        let barred = role_input("barred", &["notes.write"]);
        let barred = services.roles.create(&tenant, Actor::system(), barred).await.unwrap().id;
        let admin = tenant
            .db()
            .read_latest()
            .find::<RoleRow>()
            .filter(RoleRow::ALL_PERMISSIONS.eq(true))
            .one()
            .await
            .unwrap()
            .unwrap()
            .id;
        let write = tenant.db().begin_write().await.unwrap();
        write
            .insert(ActivationRuleRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                role_id: admin,
                max_minutes: 60,
                requires_approval: false,
                updated_by: None,
                updated_at: Timestamp::now(),
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        require_mfa(&tenant, strict).await;
        let admin = services.roles.get(&tenant, admin).await.unwrap();
        let spare = person(&services, &tenant, "spare@example.com").await;
        crate::testing::grant_admin(&tenant, spare).await;
        Office { services, tenant, admin, plain, barred, spare }
    }

    /// Quản trị viên mới có yếu tố thứ hai hợp với `way`; trả ID và passkey của họ (nếu có).
    async fn strong_admin(&self, name: &str, way: Way) -> (Uuid, Uuid) {
        let id = person(&self.services, &self.tenant, &format!("{name}@example.com")).await;
        let roles = vec![self.admin.id, self.plain];
        self.services.roles.set_user_roles(&self.tenant, Actor::system(), id, roles).await.unwrap();
        (id, self.enrol(id, way).await)
    }

    async fn enrol(&self, id: Uuid, way: Way) -> Uuid {
        if way.by_passkey() {
            return passkey(&self.tenant, id).await;
        }
        let actor = Actor::system();
        self.services.mfa.turn_on_with_secret(&self.tenant, actor, id, SECRET).await.unwrap();
        Uuid::nil()
    }

    fn operator(&self) -> Principal {
        Principal::with_all_permissions(self.spare).in_tenant(self.tenant.id())
    }

    async fn memberships(&self, id: Uuid, change: MembershipWrite) -> Result<(), Error> {
        let actor = self.operator();
        self.services
            .roles
            .set_conditional_memberships(&self.tenant, &actor, id, vec![change])
            .await
            .map(|_| ())
    }

    /// Làm `id` thôi hợp lệ theo `way`; `key`: passkey của họ.
    async fn weaken(&self, way: Way, id: Uuid, key: Uuid) -> Result<(), Error> {
        let (tenant, services) = (&self.tenant, &self.services);
        let by = Actor::user(self.spare);
        let root = tenant.id().as_uuid();
        let changes = |disabled| UserChanges { disabled, ..Default::default() };
        let at_root = |conditions, eligible| MembershipWrite {
            org_id: root,
            role_ids: vec![self.admin.id, self.plain],
            conditions: Some(conditions),
            eligible,
        };
        match way {
            Way::SelfTotp => {
                let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
                services.mfa.disable_totp(tenant, id, &code_at(SECRET, now)).await
            }
            Way::AdminTotp => services.mfa.reset(tenant, by, id).await,
            Way::SelfPasskey => services.passkeys.delete(tenant, id, key).await,
            Way::AdminPasskey => services.passkeys.remove_for(tenant, by, id, key).await,
            Way::AdminAllPasskeys => {
                services.passkeys.remove_all_for(tenant, by, id).await.map(|_| ())
            }
            Way::PasswordRevokingAll => services
                .sessions
                .change_password(tenant, id, PASSWORD, NEW_PASSWORD.to_owned(), true, None)
                .await
                .map(|_| ()),
            Way::Disable => {
                services.users.update(tenant, by, id, changes(Some(true)), None).await.map(|_| ())
            }
            Way::Delete => services.users.delete(tenant, by, id).await,
            Way::TakeRole => {
                services.roles.set_user_roles(tenant, by, id, vec![self.plain]).await.map(|_| ())
            }
            Way::TakeMembership => self.memberships(id, (root, vec![self.plain]).into()).await,
            Way::Conditions => {
                let office = Conditions {
                    allowed_ips: vec!["203.0.113.0/24".to_owned()],
                    ..Default::default()
                };
                self.memberships(id, at_root(office, Vec::new())).await
            }
            Way::Eligible => {
                self.memberships(id, at_root(Conditions::default(), vec![self.admin.id])).await
            }
            Way::GiveBan => {
                let roles = vec![self.admin.id, self.plain, self.barred];
                services.roles.set_user_roles(tenant, by, id, roles).await.map(|_| ())
            }
            Way::BanInHeldRole => {
                let input = role_input("plain", &["notes.write"]);
                services.roles.update(tenant, by, self.plain, input, None).await.map(|_| ())
            }
        }
    }

    /// Bỏ permission cấm mà [`Way::BanInHeldRole`] thêm vào role đang giữ.
    async fn lift_ban(&self) {
        let input = role_input("plain", &[]);
        let actor = Actor::system();
        self.services.roles.update(&self.tenant, actor, self.plain, input, None).await.unwrap();
    }

    /// Transaction còn mở đã gỡ TOTP của `id`, với khoá như mọi đường gỡ yếu tố thứ hai.
    async fn losing(&self, id: Uuid) -> autoxide_kernel::db::TenantTx {
        use crate::mfa::entity::TotpRow;
        let write = self.tenant.db().begin_write().await.unwrap();
        crate::user::lock_row_in(&write, id).await.unwrap();
        crate::role::lock_admin_roles(&write).await.unwrap();
        write.delete::<TotpRow>().filter(TotpRow::USER_ID.eq(id)).exec().await.unwrap();
        write
    }

    /// Có quản trị viên hợp lệ không.
    async fn guarded(&self) -> bool {
        let read = self.tenant.db().begin_write().await.unwrap();
        let found = crate::role::admin_with_second_factor(&read).await.unwrap();
        read.rollback().await.unwrap();
        found
    }

    async fn requires(&self) -> bool {
        let read = self.tenant.db().read_latest();
        let admin = read.find::<RoleRow>().filter(RoleRow::ID.eq(self.admin.id));
        admin.one().await.unwrap().unwrap().requires_mfa
    }

    /// Bật `requires_mfa` của role `admin` như một quản trị viên làm.
    async fn turn_on(&self) -> Result<(), Error> {
        let input = RoleInput {
            name: self.admin.name.clone(),
            description: self.admin.description.clone(),
            requires_mfa: true,
            ..role_input("", &[])
        };
        let actor = self.operator();
        let roles = &self.services.roles;
        roles.update_as(&self.tenant, &actor, self.admin.id, input, None).await.map(|_| ())
    }
}

async fn require_mfa(tenant: &TenantContext, on: bool) {
    let write = tenant.db().begin_write().await.unwrap();
    write
        .update::<RoleRow>()
        .set(RoleRow::REQUIRES_MFA, on)
        .filter(RoleRow::ALL_PERMISSIONS.eq(true))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

#[tokio::test]
async fn moi_duong_lam_mat_quan_tri_vien_hop_le_cuoi_cung_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let office = Office::open(test, true).await;
        let mut missed = Vec::new();
        for way in WAYS {
            let (boss, key) = office.strong_admin(&format!("{way:?}").to_lowercase(), way).await;
            let answer = office.weaken(way, boss, key).await;
            let code = answer.as_ref().err().map(Error::code);
            if code != Some(NEEDED) || !office.guarded().await {
                missed.push(format!("{way:?}: {code:?}"));
            }
            // Người vận hành gỡ được, nên lượt sau lại chỉ có một quản trị viên hợp lệ.
            office.lift_ban().await;
            crate::user::entity_for_tests::disable(&office.tenant, boss).await;
        }
        assert!(missed.is_empty(), "không bị từ chối: {missed:#?}");
    })
    .await
    .unwrap();
}

/// Còn một quản trị viên hợp lệ khác: mọi đường làm được. Role `admin` không đòi MFA: cũng vậy, không cần ai có MFA.
#[tokio::test]
async fn con_nguoi_hop_le_khac_hay_role_khong_doi_mfa_thi_nhu_thuong() {
    for strict in [true, false] {
        TestDatabase::run(async |test| {
            let office = Office::open(test, strict).await;
            if strict {
                confirmed_totp(&office.tenant, office.spare).await;
            }
            for way in WAYS {
                let name = format!("{way:?}").to_lowercase();
                let (boss, key) = office.strong_admin(&name, way).await;
                office.weaken(way, boss, key).await.unwrap_or_else(|error| {
                    panic!("{way:?} (đòi MFA: {strict}): {} {error}", error.code())
                });
                office.lift_ban().await;
            }
        })
        .await
        .unwrap();
    }
}

/// Đường cứu hộ: người vận hành máy chủ gỡ được TOTP và passkey của quản trị viên hợp lệ cuối cùng (mất thiết bị).
#[tokio::test]
async fn nguoi_van_hanh_van_go_duoc() {
    TestDatabase::run(async |test| {
        let office = Office::open(test, true).await;
        let recovery = crate::recovery::OperatorRecovery {
            users: office.services.users.clone(),
            mfa: office.services.mfa.clone(),
            passkeys: office.services.passkeys.clone(),
        };
        let (boss, _) = office.strong_admin("boss", Way::AdminTotp).await;
        recovery.reset_mfa(&office.tenant, "boss@example.com").await.unwrap();
        assert!(!office.guarded().await);
        passkey(&office.tenant, boss).await;
        assert!(office.guarded().await);
        let (_, removed) =
            recovery.remove_passkeys(&office.tenant, "boss@example.com").await.unwrap();
        assert_eq!(removed, 1);
        assert!(!office.guarded().await);
    })
    .await
    .unwrap();
}

/// `auth.require_mfa` coi mọi role của nhân sự như đòi MFA: cùng luật dù role `admin` tự nó không đòi. Nhận lời mời mang
/// role có permission cấm cũng làm quản trị viên thôi hợp lệ.
#[tokio::test]
async fn cai_dat_moi_nhan_su_va_loi_moi_cung_luat() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let boss = person(&services, &tenant, "boss@example.com").await;
        crate::testing::grant_admin(&tenant, boss).await;
        let spare = person(&services, &tenant, "spare@example.com").await;
        crate::testing::grant_admin(&tenant, spare).await;
        let system = Actor::system();
        services.mfa.turn_on_with_secret(&tenant, system, boss, SECRET).await.unwrap();
        let session = services.sessions.open_session(&tenant, boss, "password", None).await;
        let session = format!("Bearer {}", session.unwrap().access_token);
        let set = async |value: &str| {
            let answer = app
                .request(
                    autoxide_testkit::http::Method::PUT,
                    "/api/v1/kernel/settings/auth.require_mfa",
                )
                .header("authorization", &session)
                .json(json!({"value": value}))
                .send()
                .await
                .unwrap();
            assert!(answer.status_code().is_success(), "{}", answer.json());
        };
        set("true").await;
        let code = |ahead: u64| {
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
            json!({"code": code_at(SECRET, now + ahead)})
        };
        let off = Some(code(0));
        let (status, _, answer) =
            call(&app, "POST", "/me/mfa/totp/disable", Some(&session), off).await;
        assert_eq!((status, answer["code"].as_str()), (StatusCode::CONFLICT, Some(NEEDED)));

        // Recovery code: bị từ chối TRƯỚC khi tiêu, nên thử lại không làm mất code nào.
        let write = tenant.db().begin_write().await.unwrap();
        let (key, now) = (TenantKey::new(tenant.id()), Timestamp::now());
        let codes = crate::mfa::replace_recovery_codes(&write, key, boss, now).await.unwrap();
        write.commit().await.unwrap();
        for _ in 0..2 {
            let refused = services.mfa.status(&tenant, boss).await.unwrap();
            assert_eq!(refused.recovery_codes_remaining, codes.len() as u64);
            let body = Some(json!({"code": codes[0]}));
            let (status, _, answer) =
                call(&app, "POST", "/me/mfa/totp/disable", Some(&session), body).await;
            assert_eq!((status, answer["code"].as_str()), (StatusCode::CONFLICT, Some(NEEDED)));
        }
        // Quản trị viên gỡ qua REST, khoá qua MCP: cùng lời từ chối.
        let path = format!("/users/{boss}/mfa");
        let (status, _, answer) = call(&app, "DELETE", &path, Some(&session), None).await;
        assert_eq!((status, answer["code"].as_str()), (StatusCode::CONFLICT, Some(NEEDED)));
        let client = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();
        let input = json!({"id": boss, "disabled": true});
        let refused = client.call_tool(autoxide_testkit::tool("auth.update_user", input)).await;
        let refused = refused.unwrap().structured_content.unwrap();
        assert_eq!(refused["code"], NEEDED, "{refused}");
        client.cancel().await.unwrap();

        // Lời mời mang role cấm, gửi cho chính tài khoản đó.
        let barred = role_input("barred", &["notes.write"]);
        let barred = services.roles.create(&tenant, system, barred).await.unwrap().id;
        let body = json!({"email": "boss@example.com", "role_ids": [barred]});
        let (status, _, made) =
            call(&app, "POST", "/invitations", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let accept = json!({"token": crate::testing::last_token(&services)});
        let path = "/invitations/accept";
        let (status, _, answer) =
            call(&app, "POST", path, Some(&session), Some(accept.clone())).await;
        assert_eq!((status, answer["code"].as_str()), (StatusCode::CONFLICT, Some(NEEDED)));

        // Tắt cài đặt: cùng lời mời nhận được (lần bị từ chối không tiêu token), TOTP tắt được.
        set("false").await;
        let (status, _, answer) = call(&app, "POST", path, Some(&session), Some(accept)).await;
        assert!(status.is_success(), "{status} {answer}");
        let off = Some(code(30));
        let (status, _, answer) =
            call(&app, "POST", "/me/mfa/totp/disable", Some(&session), off).await;
        assert!(status.is_success(), "{status} {answer}");
    })
    .await
    .unwrap();
}

/// Hai quản trị viên hợp lệ, mỗi lệnh làm một người thôi hợp lệ, chạy cùng lúc: đúng một lệnh bị từ chối.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_lenh_dong_thoi_con_lai_mot_nguoi_hop_le() {
    TestDatabase::run(async |test| {
        let office = Office::open(test, true).await;
        let pairs = [
            (Way::AdminTotp, Way::AdminTotp),
            (Way::AdminTotp, Way::SelfPasskey),
            (Way::AdminAllPasskeys, Way::Disable),
            (Way::AdminPasskey, Way::TakeRole),
            (Way::SelfTotp, Way::Conditions),
            (Way::PasswordRevokingAll, Way::Delete),
            (Way::GiveBan, Way::SelfPasskey),
            (Way::BanInHeldRole, Way::AdminTotp),
        ];
        for (round, (left, right)) in pairs.into_iter().enumerate() {
            let (a, a_key) = office.strong_admin(&format!("a{round}"), left).await;
            let (b, b_key) = office.strong_admin(&format!("b{round}"), right).await;
            if left == Way::BanInHeldRole {
                // Chỉ `a` giữ role sắp có permission cấm.
                let (roles, actor) = (vec![office.admin.id], Actor::system());
                let given = office.services.roles.set_user_roles(&office.tenant, actor, b, roles);
                given.await.unwrap();
            }
            let (one, two) =
                tokio::join!(office.weaken(left, a, a_key), office.weaken(right, b, b_key),);
            let codes = [&one, &two].map(|answer| answer.as_ref().err().map(Error::code));
            assert!(
                codes == [Some(NEEDED), None] || codes == [None, Some(NEEDED)],
                "{left:?} + {right:?}: {codes:?}"
            );
            assert!(office.guarded().await, "{left:?} + {right:?}");
            office.lift_ban().await;
            for id in [a, b] {
                crate::user::entity_for_tests::disable(&office.tenant, id).await;
            }
        }
    })
    .await
    .unwrap();
}

/// Bật `requires_mfa` cùng lúc người có MFA duy nhất mất yếu tố thứ hai — kể cả khi đặt lại mật khẩu qua mail gỡ passkey
/// của họ (chưa đòi MFA thì được gỡ): bên nào tới trước cũng không để lại role đòi MFA mà không ai có MFA.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bat_doi_mfa_dong_thoi_voi_mat_yeu_to_khong_khoa_moi_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let office = Office::open(test, false).await;
        for round in 0..12 {
            let way = [Way::AdminTotp, Way::SelfPasskey, Way::AdminPasskey][round % 3];
            let mail = round % 3 == 2;
            let (boss, key) = office.strong_admin(&format!("boss{round}"), way).await;
            require_mfa(&office.tenant, false).await;
            let lose = async {
                if round % 2 == 1 {
                    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
                }
                if !mail {
                    return office.weaken(way, boss, key).await;
                }
                let (tenant, users) = (&office.tenant, &office.services.users);
                let actor = Actor::user(boss);
                users.recover_password(tenant, actor, boss, NEW_PASSWORD.to_owned()).await
            };
            let (lost, on) = tokio::join!(lose, office.turn_on());
            for answer in [&lost, &on] {
                if let Err(error) = answer {
                    assert_eq!(error.code(), NEEDED, "vòng {round}");
                }
            }
            assert!(
                !office.requires().await || office.guarded().await,
                "vòng {round}: {lost:?} {on:?}"
            );
            crate::user::entity_for_tests::disable(&office.tenant, boss).await;
        }
    })
    .await
    .unwrap();
}

/// Tất định: một transaction đã gỡ yếu tố của người hợp lệ khác nhưng CHƯA commit (giữ khoá như mọi đường) khi lệnh kia bắt
/// đầu. Lệnh kia phải chờ rồi mới đếm; đếm trên bản đã commit thì vẫn thấy người đó và cho qua, để lại không ai hợp lệ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lenh_sau_cho_lenh_truoc_roi_moi_dem() {
    TestDatabase::run(async |test| {
        let office = Office::open(test, true).await;
        for way in WAYS {
            let name = format!("{way:?}").to_lowercase();
            let (first, _) = office.strong_admin(&format!("first-{name}"), Way::AdminTotp).await;
            let (second, key) = office.strong_admin(&format!("second-{name}"), way).await;
            if way == Way::BanInHeldRole {
                let (roles, actor) = (vec![office.admin.id], Actor::system());
                let given =
                    office.services.roles.set_user_roles(&office.tenant, actor, first, roles);
                given.await.unwrap();
            }
            let held = office.losing(first).await;
            let commit = async { held.commit().await.unwrap() };
            let command = office.weaken(way, second, key);
            let answer = test.while_held(&office.services.database, command, commit).await.unwrap();
            assert_eq!(answer.as_ref().err().map(Error::code), Some(NEEDED), "{way:?}");
            assert!(office.guarded().await, "{way:?}");
            for id in [first, second] {
                crate::user::entity_for_tests::disable(&office.tenant, id).await;
            }
        }

        // Bật `requires_mfa` khi yếu tố duy nhất đang bị gỡ: cũng chờ, rồi từ chối.
        require_mfa(&office.tenant, false).await;
        let (boss, _) = office.strong_admin("boss", Way::AdminTotp).await;
        let held = office.losing(boss).await;
        let commit = async { held.commit().await.unwrap() };
        let answer = test.while_held(&office.services.database, office.turn_on(), commit).await;
        let answer = answer.unwrap();
        assert_eq!(answer.as_ref().err().map(Error::code), Some(NEEDED));
        assert!(!office.requires().await);
    })
    .await
    .unwrap();
}

/// Đặt `auth.require_mfa` = `value` bằng phiên `session`: (status, code).
async fn put_require_mfa(
    app: &autoxide_testkit::TestApp,
    session: &str,
    value: &str,
) -> (StatusCode, Option<String>) {
    let path = "/api/v1/kernel/settings/auth.require_mfa";
    let answer = app
        .request(autoxide_testkit::http::Method::PUT, path)
        .header("authorization", session)
        .json(json!({"value": value}))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
}

fn needed() -> (StatusCode, Option<String>) {
    (StatusCode::CONFLICT, Some(NEEDED.to_owned()))
}

/// Bật `auth.require_mfa` khi chưa quản trị viên nào dùng được role `admin` với yêu cầu đó: từ chối ở REST và MCP, không đổi gì, nói
/// phải bật đăng nhập hai bước trước. Có một người thì bật được. Role `admin` đã tự đòi MFA thì cài đặt không đổi gì với quản trị
/// viên, nên không chặn.
#[tokio::test]
async fn bat_cai_dat_khi_chua_quan_tri_vien_nao_co_mfa_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        require_mfa(&tenant, false).await;
        let boss = person(&services, &tenant, "boss@example.com").await;
        crate::testing::grant_admin(&tenant, boss).await;
        // MFA của người không phải quản trị viên, và của quản trị viên chỉ có quyền ở một dải địa chỉ, không tính.
        let ops = person(&services, &tenant, "ops@example.com").await;
        confirmed_totp(&tenant, ops).await;
        let away = person(&services, &tenant, "away@example.com").await;
        crate::testing::grant_admin(&tenant, away).await;
        confirmed_totp(&tenant, away).await;
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<crate::role::entity::UserRoleRow>()
            .set(
                crate::role::entity::UserRoleRow::CONDITIONS,
                Some(r#"{"allowed_ips":["203.0.113.0/24"]}"#.to_owned()),
            )
            .filter(crate::role::entity::UserRoleRow::USER_ID.eq(away))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let session = crate::http::test_support::bearer(&app, "boss@example.com", PASSWORD).await;
        assert_eq!(put_require_mfa(&app, &session, "true").await, needed());
        let client = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();
        let input = json!({"name": "auth.require_mfa", "value": "true"});
        let refused = client.call_tool(autoxide_testkit::tool("kernel.set_setting", input)).await;
        let refused = refused.unwrap().structured_content.unwrap();
        assert_eq!(refused["code"], NEEDED, "{refused}");
        client.cancel().await.unwrap();
        // Tắt, hay giá trị sai, không bị chốt này chặn; quản trị viên vẫn quản trị được.
        assert_eq!(put_require_mfa(&app, &session, "false").await.0, StatusCode::OK);
        let (status, _, listed) = call(&app, "GET", "/users", Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");

        confirmed_totp(&tenant, boss).await;
        assert_eq!(put_require_mfa(&app, &session, "true").await.0, StatusCode::OK);
        let (status, _, listed) = call(&app, "GET", "/users", Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(put_require_mfa(&app, &session, "false").await.0, StatusCode::OK);
        let role = json!({"name": "settings", "permissions": ["kernel.settings.manage"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&session), Some(role)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role: Uuid = role["data"]["id"].as_str().unwrap().parse().unwrap();

        // Role `admin` tự đòi MFA, quản trị viên mất MFA: người giữ quyền cài đặt vẫn bật được cho nhân sự khác.
        require_mfa(&tenant, true).await;
        services.mfa.reset_by_operator(&tenant, boss).await.unwrap();
        services.roles.set_user_roles(&tenant, Actor::system(), ops, vec![role]).await.unwrap();
        let session = services.sessions.open_session(&tenant, ops, "password", None).await;
        let session = format!("Bearer {}", session.unwrap().access_token);
        assert_eq!(put_require_mfa(&app, &session, "true").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Bật `auth.require_mfa` cùng lúc người có MFA duy nhất mất yếu tố thứ hai, tất định theo cả hai thứ tự: bên tới sau chờ bên tới
/// trước rồi mới xét, và đọc cài đặt đang lưu chứ không đọc bản nhớ của máy chủ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bat_cai_dat_dong_thoi_voi_mat_yeu_to_cho_nhau() {
    use autoxide_kernel::tenancy::TenantSettings;
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let database = app.database();
        require_mfa(&tenant, false).await;
        for name in ["boss", "spare"] {
            let id = person(&services, &tenant, &format!("{name}@example.com")).await;
            crate::testing::grant_admin(&tenant, id).await;
        }
        let boss = services.users.find_by_email(&tenant, "boss@example.com").await.unwrap();
        let boss = boss.unwrap().id;
        let settings = app.api::<dyn TenantSettings>().unwrap();
        let spare = crate::http::test_support::bearer(&app, "spare@example.com", PASSWORD).await;
        assert_eq!(put_require_mfa(&app, &spare, "false").await.0, StatusCode::OK);

        // Mất yếu tố trước (đã xét xong cài đặt, chưa commit): lệnh bật chờ, rồi thấy không còn ai.
        confirmed_totp(&tenant, boss).await;
        let losing = tenant.db().begin_write().await.unwrap();
        crate::role::lock_admin_roles(&losing).await.unwrap();
        losing
            .delete::<crate::mfa::entity::TotpRow>()
            .filter(crate::mfa::entity::TotpRow::USER_ID.eq(boss))
            .exec()
            .await
            .unwrap();
        let policy = crate::mfa::MfaPolicy::new(Some(settings.clone()));
        assert!(!policy.all_staff_locked(&losing, &tenant).await.unwrap());
        let commit = async { losing.commit().await.unwrap() };
        let answer = test.while_held(database, put_require_mfa(&app, &spare, "true"), commit).await;
        assert_eq!(answer.unwrap(), needed());

        // Bật trước (chưa commit): lệnh gỡ yếu tố chờ, rồi thấy cài đặt đã bật dù bản nhớ còn nói tắt.
        confirmed_totp(&tenant, boss).await;
        let turning_on = tenant.db().begin_write().await.unwrap();
        settings.get_locked(&turning_on, &tenant, &crate::mfa::REQUIRE_MFA).await.unwrap();
        let sql = "UPDATE kernel_tenant_settings SET value = 'true' \
                   WHERE tenant_id = :tenant AND name = 'auth.require_mfa'";
        turning_on.sql(sql).execute().await.unwrap();
        let commit = async { turning_on.commit().await.unwrap() };
        let path = format!("/users/{boss}/mfa");
        let command = call(&app, "DELETE", &path, Some(&spare), None);
        let (status, _, answer) = test.while_held(database, command, commit).await.unwrap();
        assert_eq!((status, answer["code"].as_str()), (StatusCode::CONFLICT, Some(NEEDED)));
        assert!(services.mfa.status(&tenant, boss).await.unwrap().totp_enabled);
    })
    .await
    .unwrap();
}
