//! Ảnh chụp đọc trước theo lô đã cũ khi tới lượt ghi một người: phần ghi kiểm lại dưới khoá và từ chối
//! (`auth.scim_link_changed`, bên gọi xét lại từ đầu) thay vì áp ảnh cũ. Cả SQLite và Postgres.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::{Queries as _, TenantKey};
use uuid::Uuid;

use super::*;
use crate::role::{RoleInput, ScimTarget};
use crate::scim::entity::ScimMemberRow;

fn id(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap()
}

/// Các service đọc hạn mức của gói giả, như app.
fn limited_roles(setup: &Setup) -> crate::role::RoleService {
    crate::role::RoleService::new(
        setup.services.roles.catalog().clone(),
        autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
    )
    .with_entitlements(setup.app.modules().entitlements())
}

async fn boss(setup: &Setup) -> autoxide_kernel::access::Principal {
    let boss = crate::role::active_admin_ids(&setup.tenant.db().read_latest()).await.unwrap()[0];
    setup.services.roles.principal(&setup.tenant, boss).await.unwrap()
}

/// Lúc xét, người đó chưa ở nhóm nào (ảnh chụp: gỡ role); lúc ghi, nhóm đã cấp lại role đó. Không được gỡ.
#[tokio::test]
async fn khong_go_role_ma_nhom_vua_cap_lai() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let person = user(&setup, &setup.admin_token, "back@alpha.example").await;
        let group_id = group(&setup, "Ops", &[&person]).await;
        assert_eq!(map(&setup, &group_id, "sync").await.0, StatusCode::CREATED);
        let roles = limited_roles(&setup);
        let authority = boss(&setup).await;
        let mut batch = roles.scim_batch(&setup.tenant, &[id(&person)]).await.unwrap();
        let (waiting, basis) = (BTreeSet::new(), BTreeMap::new());
        let target =
            ScimTarget { wanted: BTreeSet::new(), waiting: &waiting, basis: &basis, link: None };
        let error = roles
            .sync_scim_grants(
                &setup.tenant,
                Actor::system(),
                &authority,
                &mut batch,
                id(&person),
                target,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "auth.scim_link_changed", "{error:?}");
        assert!(crate::role::has_membership(&setup.tenant, id(&person)).await.unwrap());
        assert!(setup.plan.used().contains(&reference(&person)), "chỗ của người còn role");
    })
    .await
    .unwrap();
}

/// Ảnh chụp nói người đó đang giữ role (không cần giữ chỗ); lúc ghi họ đã mất hết role. Thêm role lúc này mà gói hết
/// chỗ thì không được vượt gói.
#[tokio::test]
async fn anh_chup_cu_khong_lam_vuot_han_muc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let person = user(&setup, &setup.admin_token, "gone@alpha.example").await;
        let group_id = group(&setup, "Ops", &[&person]).await;
        assert_eq!(map(&setup, &group_id, "sync").await.0, StatusCode::CREATED);
        let roles = limited_roles(&setup);
        let authority = boss(&setup).await;
        let mut batch = roles.scim_batch(&setup.tenant, &[id(&person)]).await.unwrap();
        // Người quản trị gỡ tay mọi role của họ, gói vừa đầy.
        roles.set_user_roles(&setup.tenant, Actor::system(), id(&person), vec![]).await.unwrap();
        assert!(!setup.plan.used().contains(&reference(&person)));
        setup.plan.set_max(setup.plan.used().len());
        let pair = (setup.tenant.id().as_uuid(), id(&role_id(&setup, "sync").await));
        let member = setup
            .tenant
            .db()
            .read_latest()
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::USER_ID.eq(id(&person)))
            .one()
            .await
            .unwrap()
            .unwrap();
        let (waiting, basis) = (BTreeSet::new(), BTreeMap::from([(pair, vec![member.id])]));
        let target = ScimTarget {
            wanted: BTreeSet::from([pair]),
            waiting: &waiting,
            basis: &basis,
            link: None,
        };
        let error = roles
            .sync_scim_grants(
                &setup.tenant,
                Actor::system(),
                &authority,
                &mut batch,
                id(&person),
                target,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "limit_exceeded", "{error:?}");
        assert!(!crate::role::has_membership(&setup.tenant, id(&person)).await.unwrap());
    })
    .await
    .unwrap();
}

/// Lần thêm role bỏ qua bước đếm admin khi role không cấm gì; role CÓ permission cấm tới admin cuối cùng thì vẫn bị
/// chặn (người giữ role cấm không còn tính là admin).
#[tokio::test]
async fn them_role_cam_cho_admin_cuoi_cung_thi_bi_chan() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let authority = boss(&setup).await;
        let boss_id = authority.user_id();
        let input = RoleInput {
            denies: vec!["auth.users.read".to_owned()],
            requires_mfa: false,
            name: "blocked".to_owned(),
            description: String::new(),
            permissions: Vec::new(),
            grants: Vec::new(),
        };
        let role =
            setup.services.roles.create(&setup.tenant, Actor::system(), input).await.unwrap();
        let group_id = group(&setup, "Blocked", &[]).await;
        assert_eq!(map(&setup, &group_id, "blocked").await.0, StatusCode::CREATED);
        let member = ScimMemberRow {
            tenant_id: TenantKey::new(setup.tenant.id()),
            id: Uuid::now_v7(),
            group_id: id(&group_id),
            user_id: boss_id,
            added_by: Some(boss_id),
            created_at: autoxide_kernel::time::Timestamp::now(),
        };
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        transaction.insert(member.clone()).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let roles = limited_roles(&setup);
        let pair = (setup.tenant.id().as_uuid(), role.id);
        let mut batch = roles.scim_batch(&setup.tenant, &[boss_id]).await.unwrap();
        let (waiting, basis) = (BTreeSet::new(), BTreeMap::from([(pair, vec![member.id])]));
        let target = ScimTarget {
            wanted: BTreeSet::from([pair]),
            waiting: &waiting,
            basis: &basis,
            link: None,
        };
        let error = roles
            .sync_scim_grants(
                &setup.tenant,
                Actor::system(),
                &authority,
                &mut batch,
                boss_id,
                target,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "auth.last_admin", "{error:?}");
        assert!(is_admin(&setup, &boss_id.to_string()).await);
    })
    .await
    .unwrap();
}

/// Lúc xét, `authority` chưa cấp được role (nên chưa giữ chỗ hạn mức); lúc ghi, role đã được sửa thành cấp được. Không
/// cấp khi chưa giữ chỗ: xét lại từ đầu.
#[tokio::test]
async fn role_vua_thanh_cap_duoc_thi_giu_cho_truoc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let person = user(&setup, &setup.admin_token, "later@alpha.example").await;
        let group_id = group(&setup, "Later", &[]).await;
        let input = |permission: &str| RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "later".to_owned(),
            description: String::new(),
            permissions: vec![permission.to_owned()],
            grants: Vec::new(),
        };
        let role = setup
            .services
            .roles
            .create(&setup.tenant, Actor::system(), input("auth.users.read"))
            .await
            .unwrap();
        assert_eq!(map(&setup, &group_id, "later").await.0, StatusCode::CREATED);
        let member = ScimMemberRow {
            tenant_id: TenantKey::new(setup.tenant.id()),
            id: Uuid::now_v7(),
            group_id: id(&group_id),
            user_id: id(&person),
            added_by: Some(boss(&setup).await.user_id()),
            created_at: autoxide_kernel::time::Timestamp::now(),
        };
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        transaction.insert(member.clone()).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let roles = limited_roles(&setup);
        // Người chỉ cấp được role có đúng `auth.scim.manage`.
        let low = autoxide_kernel::access::Principal::new(
            Uuid::now_v7(),
            ["auth.scim.manage".to_owned()],
        )
        .in_tenant(setup.tenant.id());
        let pair = (setup.tenant.id().as_uuid(), role.id);
        let (waiting, basis) = (BTreeSet::new(), BTreeMap::from([(pair, vec![member.id])]));
        let mut batch = roles.scim_batch(&setup.tenant, &[id(&person)]).await.unwrap();
        for (round, editable) in [false, true].into_iter().enumerate() {
            if editable {
                let transaction = setup.tenant.db().begin_write().await.unwrap();
                transaction
                    .update::<crate::role::entity::RolePermissionRow>()
                    .set(
                        crate::role::entity::RolePermissionRow::PERMISSION,
                        "auth.scim.manage".to_owned(),
                    )
                    .filter(crate::role::entity::RolePermissionRow::ROLE_ID.eq(role.id))
                    .exec()
                    .await
                    .unwrap();
                transaction.commit().await.unwrap();
            }
            let target = ScimTarget {
                wanted: BTreeSet::from([pair]),
                waiting: &waiting,
                basis: &basis,
                link: None,
            };
            let result = roles
                .sync_scim_grants(
                    &setup.tenant,
                    Actor::system(),
                    &low,
                    &mut batch,
                    id(&person),
                    target,
                )
                .await;
            match round {
                0 => assert!(!result.unwrap(), "chưa cấp được thì không đổi gì"),
                _ => assert_eq!(result.unwrap_err().code(), "auth.scim_link_changed"),
            }
            assert!(!crate::role::has_membership(&setup.tenant, id(&person)).await.unwrap());
            assert!(!setup.plan.used().contains(&reference(&person)));
        }
    })
    .await
    .unwrap();
}
