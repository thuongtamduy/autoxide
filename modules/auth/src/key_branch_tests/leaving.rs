//! Tài khoản rời nhánh của key giữa lúc kiểm phạm vi và lúc ghi: phạm vi xét lại dưới khoá, nên lệnh bị từ chối như với
//! mọi tài khoản ngoài nhánh, và không đổi gì.

use super::*;
use crate::role::conditions::RequestFacts;
use crate::service_account::{ServiceAccountChanges, ServiceAccounts};
use crate::user::{UserAdmin, UserChanges, lock_row_in};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;

/// Đưa `user` tới nút `unit` trong một transaction khoá như lệnh gán membership, còn mở khi `command` bắt đầu: `command`
/// kiểm trên bản đã commit (còn trong nhánh), rồi chờ khoá tới khi lần dời commit.
async fn while_moving<T>(
    shop: &Shop,
    user: Uuid,
    unit: OrgId,
    command: impl Future<Output = T>,
) -> T {
    let write = shop.services.tenant.db().begin_write().await.unwrap();
    lock_row_in(&write, user).await.unwrap();
    write
        .update::<UserRoleRow>()
        .set(UserRoleRow::ORG_ID, Some(unit.as_uuid()))
        .filter(UserRoleRow::USER_ID.eq(user))
        .exec()
        .await
        .unwrap();
    let commit = async {
        // Đủ lâu để lệnh qua bước kiểm trước khi ghi; chậm hơn thì bước đó từ chối, kết quả vẫn đúng.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        write.commit().await.unwrap();
    };
    tokio::join!(commit, command).1
}

fn code<T>(answer: Result<T, Error>) -> Option<String> {
    answer.err().map(|error| error.code().to_owned())
}

/// Người gọi của key `bearer`, như lúc xác thực request.
async fn caller(shop: &Shop, bearer: &str) -> Principal {
    let secret = bearer.trim_start_matches("Bearer ");
    let facts = RequestFacts::new(None);
    shop.services.api_keys.authenticate(&shop.services.tenant, secret, &facts).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tai_khoan_roi_nhanh_giua_luc_kiem_va_luc_ghi() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let manage = ["auth.users.manage", "auth.users.read", "auth.service_accounts.manage"];
        let bound = shop.key(Some(shop.a), &manage).await;
        let key = caller(&shop, &bound).await;
        let services = &shop.services;
        let tenant = &services.tenant;
        let admin = UserAdmin::new(&services.users, &services.roles, &services.sessions);
        let robots = ServiceAccounts { users: &services.users, roles: &services.roles };
        let (person, robot) = (shop.id("in-a"), shop.id("robot-a"));
        let session = services.sessions.open_session(tenant, person, "password", None).await;
        let refresh = session.unwrap().refresh_token;

        let renamed = UserChanges { name: Some("Renamed".to_owned()), ..Default::default() };
        let locked = UserChanges { disabled: Some(true), ..Default::default() };
        let mut answers = Vec::new();
        for changes in [renamed, locked] {
            let command = admin.update_staff(tenant, &key, person, changes, None);
            answers.push(("update", code(while_moving(&shop, person, shop.b, command).await)));
            while_moving(&shop, person, shop.a, async {}).await;
        }
        let command = admin.end_sessions(tenant, &key, person);
        answers.push(("sessions", code(while_moving(&shop, person, shop.b, command).await)));
        while_moving(&shop, person, shop.a, async {}).await;
        for (name, disabled) in [(Some("Renamed".to_owned()), None), (None, Some(true))] {
            let changes = ServiceAccountChanges { name, disabled };
            let command = robots.update(tenant, &key, robot, changes, None);
            answers.push(("robot", code(while_moving(&shop, robot, shop.b, command).await)));
            while_moving(&shop, robot, shop.a, async {}).await;
        }
        let command = robots.delete(tenant, &key, robot, None);
        answers.push(("delete robot", code(while_moving(&shop, robot, shop.b, command).await)));
        for (what, code) in &answers {
            assert_eq!(code.as_deref(), Some(STRONGER.1), "{what}: {answers:?}");
        }
        for (id, name) in [(person, "in-a"), (robot, "robot-a")] {
            let kept = services.users.get_latest(tenant, id).await.unwrap().unwrap();
            assert!(kept.is_active() && kept.name == name, "{kept:?}");
        }
        services.sessions.refresh(Some(tenant), &refresh).await.unwrap();
    })
    .await
    .unwrap();
}

/// Như trên qua REST, cho phần có chốt ở handler: số điện thoại, passkey, xác thực danh tính, API key, thư xác minh email.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn roi_nhanh_giua_chung_qua_rest() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let manage = [
            "auth.users.manage",
            "auth.users.read",
            "auth.passkeys.manage",
            "auth.identity_verifications.manage",
            "auth.api_keys.manage",
            "auth.service_accounts.manage",
        ];
        let bound = shop.key(Some(shop.a), &manage).await;
        let person = shop.id("in-a");
        let passkey = crate::testing::passkey(&shop.services.tenant, person).await;
        let key = key_of(&shop, person).await;
        let user = format!("/users/{person}");
        let phone = json!({"phone": "+84901234567"});
        shop.allows(&shop.session, "PUT", &format!("{user}/phone"), Some(phone)).await;
        let cases = [
            ("PATCH", user.clone(), Some(json!({"name": "Renamed"}))),
            ("DELETE", format!("{user}/sessions"), None),
            ("PUT", format!("{user}/phone"), Some(json!({"phone": "+84907654321"}))),
            ("DELETE", format!("{user}/phone"), None),
            ("DELETE", format!("{user}/passkeys/{passkey}"), None),
            ("DELETE", format!("{user}/passkeys"), None),
            ("DELETE", format!("{user}/identity-verification"), None),
            ("POST", format!("{user}/email/verification"), None),
            ("DELETE", format!("/all-api-keys/{key}"), None),
        ];
        let mut missed = Vec::new();
        for (method, path, body) in cases {
            let command = shop.send(&bound, method, &path, body);
            let (status, (), answer) = while_moving(&shop, person, shop.b, command).await;
            if (status, answer["code"].as_str()) != (STRONGER.0, Some(STRONGER.1)) {
                missed.push(format!("{method} {path}: {status} {answer}"));
            }
            while_moving(&shop, person, shop.a, async {}).await;
        }
        assert!(missed.is_empty(), "{missed:#?}");
        // Không lệnh nào đổi gì.
        let seen = shop.allows(&shop.session, "GET", &format!("{user}/phone"), None).await;
        assert_eq!(seen["data"]["phone"], "+84901234567", "{seen}");
        let seen = shop.allows(&shop.session, "GET", &format!("{user}/passkeys"), None).await;
        assert_eq!(listed(&seen, "id"), BTreeSet::from([passkey]), "{seen}");
        shop.allows(&shop.session, "DELETE", &format!("/all-api-keys/{key}"), None).await;
    })
    .await
    .unwrap();
}

/// Mỗi service tự xét lại: gọi thẳng với key gắn đơn vị trên tài khoản đã ở ngoài nhánh (bước kiểm ở tầng trên coi như đã
/// qua) thì bị từ chối. Gồm cả việc key không tự gọi được qua REST vì đòi xác nhận lại, mà lệnh agent đã được duyệt thì có.
#[tokio::test]
async fn service_tu_xet_lai_pham_vi_cua_key() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let bound = shop.key(Some(shop.a), &["auth.users.manage", "auth.users.read"]).await;
        let key = caller(&shop, &bound).await;
        let services = &shop.services;
        let tenant = &services.tenant;
        let phones = crate::testing::phone_service(services, None, None);
        let identities = crate::testing::identity_service(services);
        let other = shop.id("in-b");
        let passkey = crate::testing::passkey(tenant, other).await;
        crate::testing::confirmed_totp(tenant, other).await;
        let locked = UserChanges { disabled: Some(true), ..Default::default() };
        let missing = autoxide_kernel::unstable::version::Precondition::Missing;
        let password = "violet harbor lantern gravel 2026".to_owned();
        let kind = crate::user::entity::PERSON;
        let answers = [
            code(services.mfa.reset(tenant, &key, other).await),
            code(services.passkeys.remove_for(tenant, &key, other, passkey).await),
            code(services.passkeys.remove_all_for(tenant, &key, other).await),
            code(services.users.update(tenant, &key, other, locked, None).await),
            code(services.users.delete_account(tenant, &key, other, kind, None).await),
            code(services.users.set_initial_password(tenant, &key, other, password).await),
            code(services.sessions.revoke_sessions(tenant, &key, other, None).await),
            code(phones.set_verified(tenant, &key, other, "+84901234567", missing).await),
            code(phones.remove(tenant, &key, other, "administrator", missing).await),
            code(identities.remove_by_administrator(tenant, &key, other, None).await),
        ];
        let expected = vec![Some(STRONGER.1.to_owned()); answers.len()];
        assert_eq!(answers.to_vec(), expected);
        assert!(services.mfa.status(tenant, other).await.unwrap().totp_enabled);
        // Quản trị viên trong phiên thì làm được.
        let root = services.users.find_by_email(tenant, "root@example.com").await.unwrap().unwrap();
        let root = services.roles.principal(tenant, root.id).await.unwrap();
        services.mfa.reset(tenant, &root, other).await.unwrap();
        services.passkeys.remove_all_for(tenant, &root, other).await.unwrap();
    })
    .await
    .unwrap();
}
