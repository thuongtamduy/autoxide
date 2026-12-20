//! Mất yếu tố thứ hai cuối cùng (tự tắt TOTP, quản trị tắt MFA, gỡ passkey cuối) thì quyền tạm kết thúc và chia sẻ làm
//! bằng nó bị rút, như tắt tài khoản; còn yếu tố khác thì không. Kích hoạt role cần MFA khi không còn yếu tố thứ hai bị
//! từ chối dưới khoá dòng người dùng. Cả SQLite và Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::share_withdraw_tests::{Probe, shares};
use super::*;
use crate::http::test_support::app_built;
use crate::mfa::service::tests::code_at;

/// Một cách làm mất yếu tố thứ hai.
#[derive(Clone, Copy, Debug)]
enum Way {
    /// Ada tự tắt TOTP bằng mã hiện tại.
    SelfTotp,
    /// Quản trị viên tắt MFA của ada.
    AdminTotp,
    /// Ada tự gỡ passkey (duy nhất) của mình.
    SelfPasskey,
    /// Quản trị viên gỡ một passkey của ada.
    AdminPasskey,
    /// Quản trị viên gỡ mọi passkey của ada.
    AdminAllPasskeys,
    /// Ada đổi mật khẩu kèm gỡ mọi cách vào khác (`revoke_other_credentials`): passkey bị gỡ.
    PasswordRevokingAll,
    /// Đặt lại mật khẩu qua mail: passkey (không phải yếu tố thứ hai bắt buộc của role) bị gỡ.
    PasswordReset,
    /// Đặt lại mật khẩu qua mail khi tài khoản chưa từng có yếu tố thứ hai: không mất gì.
    PasswordResetWithoutFactor,
}

/// Mật khẩu mới hợp lệ (đủ dài, không chứa tên / email).
const NEW_PASSWORD: &str = "violet harbor lantern gravel 2026";

/// Passkey thử của `user` (ghi thẳng: nghi thức WebAuthn không cần cho việc gỡ); trả id.
async fn passkey(tenant: &TenantContext, user: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(crate::passkey::entity::PasskeyRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            user_id: user,
            credential_id: id.as_bytes().to_vec(),
            user_handle: user.as_bytes().to_vec(),
            static_state: Vec::new(),
            dynamic_state: Vec::new(),
            name: "key".to_owned(),
            created_at: Timestamp::now(),
            last_used_at: None,
            aaguid: None,
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
    id
}

/// TOTP đã xác nhận của `user` ghi thẳng (lệnh tắt của quản trị viên không cần secret thật).
async fn confirmed_totp(tenant: &TenantContext, user: Uuid) {
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(crate::mfa::entity::TotpRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id: user,
            secret: "secret".to_owned(),
            confirmed_at: Some(Timestamp::now()),
            last_used_step: None,
            created_at: Timestamp::now(),
            failed_attempts: 0,
            locked_until: None,
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Bật TOTP qua REST cho người cầm `bearer` (phiên hiện tại giữ nguyên); trả secret.
async fn turn_on_totp(app: &TestApp, bearer: &str) -> String {
    let body = json!({"current_password": PASSWORD});
    let (status, _, setup) = call(app, "POST", "/me/mfa/totp", Some(bearer), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    let secret = setup["data"]["secret"].as_str().unwrap().to_owned();
    let body = json!({"code": code_at(&secret, now_unix())});
    let (status, _, on) = call(app, "POST", "/me/mfa/totp/confirm", Some(bearer), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{on}");
    secret
}

fn now_unix() -> u64 {
    u64::try_from(Timestamp::now().as_unix_seconds()).unwrap()
}

/// Số lần kích hoạt đang chạy của `user`.
async fn running(tenant: &TenantContext, user: Uuid) -> i64 {
    tenant
        .db()
        .read_latest()
        .find::<ActivationRow>()
        .filter(ActivationRow::USER_ID.eq(user))
        .filter(ActivationRow::STATUS.eq("active".to_owned()))
        .count()
        .await
        .unwrap()
}

/// Ada có yếu tố thứ hai theo `way` (và passkey thêm khi `spare`), kích hoạt role rồi chia một bản ghi; mất yếu tố theo
/// `way`. Trả (số chia sẻ còn sống, số lần kích hoạt còn chạy).
async fn lose(test: &TestDatabase, way: Way, spare: bool) -> (usize, i64) {
    let (app, services) = app_built(test, false, |builder| builder.module(Probe)).await;
    let tenant = services.tenant.clone();
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
    let admin = bearer_home(&app, "root@example.com", PASSWORD).await;
    let body = json!({"name": "sharer", "permissions": ["probe.read", "probe.write"]});
    let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{role}");
    let role_id = role["data"]["id"].as_str().unwrap().to_owned();
    let rule = json!({"max_minutes": 60, "requires_approval": false});
    let path = format!("/roles/{role_id}/activation");
    let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(rule)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let ada_id =
        services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
    let memberships = json!({"memberships": [{
        "org_id": tenant.id().as_uuid(), "role_ids": [role_id], "eligible_role_ids": [role_id],
    }]});
    let path = format!("/users/{ada_id}/memberships");
    let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(memberships)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let ada = bearer_home(&app, "ada@example.com", PASSWORD).await;

    let secret = match way {
        Way::SelfTotp | Way::AdminTotp => Some(turn_on_totp(&app, &ada).await),
        _ => None,
    };
    let key = match way {
        Way::SelfPasskey
        | Way::AdminPasskey
        | Way::AdminAllPasskeys
        | Way::PasswordRevokingAll
        | Way::PasswordReset => Some(passkey(&tenant, ada_id).await),
        _ => None,
    };
    if spare {
        passkey(&tenant, ada_id).await;
    }

    let (status, _, active) = call(
        &app,
        "POST",
        "/me/role-activations",
        Some(&ada),
        Some(activation(&role_id, &tenant, 30)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{active}");
    let item = Uuid::now_v7();
    let body = json!({
        "object_kind": "probe.item", "object_id": item, "subject_kind": "user",
        "subject_id": Uuid::now_v7(), "relation": "viewer",
    });
    let (status, shared) = shares(&app, "POST", "", &ada, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{shared}");

    let (status, body) = match way {
        Way::SelfTotp => {
            // Bước kế tiếp (trong độ lệch cho phép): mã của bước vừa xác nhận không dùng lại được.
            let code = code_at(secret.as_deref().unwrap(), now_unix() + 30);
            let body = json!({"code": code});
            let (status, _, body) =
                call(&app, "POST", "/me/mfa/totp/disable", Some(&ada), Some(body)).await;
            (status, body)
        }
        Way::AdminTotp => {
            let path = format!("/users/{ada_id}/mfa");
            let (status, _, body) = call(&app, "DELETE", &path, Some(&admin), None).await;
            (status, body)
        }
        Way::SelfPasskey => {
            let path = format!("/me/passkeys/{}", key.unwrap());
            let (status, _, body) = call(&app, "DELETE", &path, Some(&ada), None).await;
            (status, body)
        }
        Way::AdminPasskey => {
            let path = format!("/users/{ada_id}/passkeys/{}", key.unwrap());
            let (status, _, body) = call(&app, "DELETE", &path, Some(&admin), None).await;
            (status, body)
        }
        Way::AdminAllPasskeys => {
            let path = format!("/users/{ada_id}/passkeys");
            let (status, _, body) = call(&app, "DELETE", &path, Some(&admin), None).await;
            (status, body)
        }
        Way::PasswordRevokingAll => {
            let body = json!({
                "current_password": PASSWORD, "new_password": NEW_PASSWORD,
                "revoke_other_credentials": true,
            });
            let (status, _, body) =
                call(&app, "POST", "/me/password", Some(&ada), Some(body)).await;
            (status, body)
        }
        Way::PasswordReset | Way::PasswordResetWithoutFactor => {
            let body = json!({"email": "ada@example.com"});
            let (status, _, asked) = call(&app, "POST", "/password-reset", None, Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
            crate::testing::send_resets(&services).await;
            let token = crate::testing::last_token(&services);
            let body = json!({"token": token, "password": NEW_PASSWORD});
            let (status, _, body) =
                call(&app, "POST", "/password-reset/confirm", None, Some(body)).await;
            (status, body)
        }
    };
    assert!(status.is_success(), "{way:?}: {status} {body}");
    let listing = format!("?object_kind=probe.item&object_id={item}");
    let (status, listed) = shares(&app, "GET", &listing, &admin, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    (listed["data"].as_array().unwrap().len(), running(&tenant, ada_id).await)
}

#[tokio::test]
async fn tu_tat_totp_ket_thuc_quyen_tam_rut_chia_se() {
    TestDatabase::run(async |test| assert_eq!(lose(test, Way::SelfTotp, false).await, (0, 0)))
        .await
        .unwrap();
}

#[tokio::test]
async fn quan_tri_tat_mfa_ket_thuc_quyen_tam_rut_chia_se() {
    TestDatabase::run(async |test| assert_eq!(lose(test, Way::AdminTotp, false).await, (0, 0)))
        .await
        .unwrap();
}

#[tokio::test]
async fn tu_go_passkey_cuoi_ket_thuc_quyen_tam_rut_chia_se() {
    TestDatabase::run(async |test| assert_eq!(lose(test, Way::SelfPasskey, false).await, (0, 0)))
        .await
        .unwrap();
}

#[tokio::test]
async fn quan_tri_go_passkey_cuoi_ket_thuc_quyen_tam_rut_chia_se() {
    TestDatabase::run(async |test| {
        assert_eq!(lose(test, Way::AdminPasskey, false).await, (0, 0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quan_tri_go_moi_passkey_ket_thuc_quyen_tam_rut_chia_se() {
    TestDatabase::run(async |test| {
        assert_eq!(lose(test, Way::AdminAllPasskeys, false).await, (0, 0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_mat_khau_go_moi_cach_vao_ket_thuc_quyen_tam_rut_chia_se() {
    TestDatabase::run(async |test| {
        assert_eq!(lose(test, Way::PasswordRevokingAll, false).await, (0, 0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dat_lai_mat_khau_go_passkey_ket_thuc_quyen_tam_rut_chia_se() {
    TestDatabase::run(async |test| assert_eq!(lose(test, Way::PasswordReset, false).await, (0, 0)))
        .await
        .unwrap();
}

// Chưa từng có yếu tố thứ hai: đặt lại mật khẩu không gỡ gì, quyền tạm và chia sẻ còn nguyên.
#[tokio::test]
async fn dat_lai_mat_khau_khong_co_yeu_to_thu_hai_giu_quyen_tam() {
    TestDatabase::run(async |test| {
        assert_eq!(lose(test, Way::PasswordResetWithoutFactor, false).await, (1, 1));
    })
    .await
    .unwrap();
}

// Khách bắt mọi nhân sự bật MFA (`auth.require_mfa`): kích hoạt role (không tự đòi MFA) cần MFA với nhân sự, không với
// người dùng cuối hay tài khoản dịch vụ.
#[tokio::test]
async fn khach_bat_mfa_cho_nhan_su_thi_kich_hoat_can_mfa() {
    TestDatabase::run(async |test| {
        let (_app, services) = crate::http::test_support::app(test).await;
        let tenant = services.tenant.clone();
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let role = crate::role::entity::RoleRow {
            requires_mfa: false,
            ..tenant
                .db()
                .read_latest()
                .find::<crate::role::entity::RoleRow>()
                .one()
                .await
                .unwrap()
                .unwrap()
        };
        let read = tenant.db().read_latest();
        let needs = async |all_staff| {
            crate::role::service::activation_needs_mfa(&read, &role, ada, all_staff).await.unwrap()
        };
        assert!(needs(true).await, "nhân sự, khách bắt MFA");
        assert!(!needs(false).await, "khách không bắt, role không đòi");
        for (column, value) in [("realm", "end_user"), ("kind", "service")] {
            let write = tenant.db().begin_write().await.unwrap();
            write
                .sql(&format!(
                    "UPDATE auth_user SET {column} = :value WHERE tenant_id = :tenant AND id = :id"
                ))
                .bind("value", value.to_owned())
                .bind("id", ada)
                .execute()
                .await
                .unwrap();
            write.commit().await.unwrap();
            assert!(!needs(true).await, "{column} = {value}");
            let write = tenant.db().begin_write().await.unwrap();
            let back = if column == "realm" { "staff" } else { "person" };
            write
                .sql(&format!(
                    "UPDATE auth_user SET {column} = :value WHERE tenant_id = :tenant AND id = :id"
                ))
                .bind("value", back.to_owned())
                .bind("id", ada)
                .execute()
                .await
                .unwrap();
            write.commit().await.unwrap();
        }
    })
    .await
    .unwrap();
}

// Còn yếu tố thứ hai khác (một passkey nữa): không mất MFA, quyền tạm và chia sẻ còn nguyên.
#[tokio::test]
async fn tat_totp_con_passkey_thi_quyen_tam_con() {
    TestDatabase::run(async |test| assert_eq!(lose(test, Way::AdminTotp, true).await, (1, 1)))
        .await
        .unwrap();
}

#[tokio::test]
async fn go_mot_passkey_con_passkey_khac_thi_quyen_tam_con() {
    TestDatabase::run(async |test| assert_eq!(lose(test, Way::SelfPasskey, true).await, (1, 1)))
        .await
        .unwrap();
}

/// Ada đủ điều kiện cho role `reader` và role đòi MFA; trả (app, services, id ada, input kích hoạt).
async fn strict_role(test: &TestDatabase) -> (TestApp, crate::testing::Services, Uuid, Uuid) {
    let (app, services) = crate::http::test_support::app(test).await;
    let tenant = services.tenant.clone();
    let (_, _, role_id) = eligible_ada(&app, &services, false).await;
    let role_id: Uuid = role_id.parse().unwrap();
    let write = tenant.db().begin_write().await.unwrap();
    write
        .update::<crate::role::entity::RoleRow>()
        .set(crate::role::entity::RoleRow::REQUIRES_MFA, true)
        .filter(crate::role::entity::RoleRow::ID.eq(role_id))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
    let ada_id =
        services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
    (app, services, ada_id, role_id)
}

fn input(tenant: &TenantContext, role_id: Uuid) -> crate::role::activation::ActivationInput {
    crate::role::activation::ActivationInput {
        role_id,
        org_id: tenant.id().as_uuid(),
        reason: "Check who signed up this week".to_owned(),
        minutes: 30,
    }
}

/// Role đòi MFA, tài khoản không còn yếu tố thứ hai: kích hoạt bị từ chối (quyền dựng lúc còn MFA vẫn không qua) —
/// đối chứng: có TOTP thì kích hoạt được. Tất định.
#[tokio::test]
async fn kich_hoat_role_doi_mfa_khi_khong_con_mfa_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (_app, services, ada_id, role_id) = strict_role(test).await;
        let tenant = services.tenant.clone();
        let principal = autoxide_kernel::access::Principal::new(ada_id, Vec::<String>::new());
        let refused = services
            .roles
            .activate(&tenant, &principal, input(&tenant, role_id))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.role_requires_mfa");
        assert_eq!(running(&tenant, ada_id).await, 0);
        confirmed_totp(&tenant, ada_id).await;
        services.roles.activate(&tenant, &principal, input(&tenant, role_id)).await.unwrap();
        assert_eq!(running(&tenant, ada_id).await, 1);
    })
    .await
    .unwrap();
}

/// Tắt MFA đua với kích hoạt role đòi MFA: dù bên nào tới trước, sau cả hai không còn lần kích hoạt nào chạy (kích hoạt
/// tới sau thì bị từ chối, tới trước thì lệnh tắt kết thúc nó).
#[tokio::test]
async fn tat_mfa_dua_voi_kich_hoat_khong_de_lai_quyen_tam() {
    TestDatabase::run(async |test| {
        let (_app, services, ada_id, role_id) = strict_role(test).await;
        let tenant = services.tenant.clone();
        let principal = autoxide_kernel::access::Principal::new(ada_id, Vec::<String>::new());
        for round in 0..8 {
            confirmed_totp(&tenant, ada_id).await;
            let (reset, activated) = tokio::join!(
                services.mfa.reset(&tenant, Actor::system(), ada_id),
                services.roles.activate(&tenant, &principal, input(&tenant, role_id)),
            );
            reset.unwrap();
            if let Err(error) = activated {
                assert_eq!(error.code(), "auth.role_requires_mfa", "vòng {round}");
            }
            assert_eq!(running(&tenant, ada_id).await, 0, "vòng {round}");
        }
    })
    .await
    .unwrap();
}

/// Gỡ passkey (yếu tố thứ hai duy nhất) đua với kích hoạt role đòi MFA: sau cả hai không còn lần kích hoạt nào chạy.
#[tokio::test]
async fn go_passkey_dua_voi_kich_hoat_khong_de_lai_quyen_tam() {
    TestDatabase::run(async |test| {
        let (_app, services, ada_id, role_id) = strict_role(test).await;
        let tenant = services.tenant.clone();
        let principal = autoxide_kernel::access::Principal::new(ada_id, Vec::<String>::new());
        for round in 0..8 {
            let key = passkey(&tenant, ada_id).await;
            let (removed, activated) = tokio::join!(
                services.passkeys.remove_for(&tenant, Actor::system(), ada_id, key),
                services.roles.activate(&tenant, &principal, input(&tenant, role_id)),
            );
            removed.unwrap();
            if let Err(error) = activated {
                assert_eq!(error.code(), "auth.role_requires_mfa", "vòng {round}");
            }
            assert_eq!(running(&tenant, ada_id).await, 0, "vòng {round}");
        }
    })
    .await
    .unwrap();
}
