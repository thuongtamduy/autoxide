//! `PermissionHolders` với nhiều lần kích hoạt: câu trang không phình theo từng lần, danh sách id lớn vẫn chạy. Cả
//! SQLite và Postgres.

use std::collections::BTreeSet;

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::HolderQuery;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::*;
use crate::role::activation::{ACTIVE, ActivationRow};
use crate::role::entity::UserRoleRow;
use crate::user::entity::UserRow;

/// Nhiều lần kích hoạt đang chạy (kể cả mồ côi): câu trang không phình theo từng lần (SQLite từ chối biểu thức quá
/// sâu), kết quả vẫn đúng.
#[tokio::test]
async fn nhieu_lan_kich_hoat() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0]).await;
        let reader = make_role(&tenant, role(&[("notes.read", "tenant")])).await;
        let (now, hour) = (Timestamp::now(), Duration::from_hours(1));
        let write = tenant.db().begin_write().await.unwrap();
        for _ in 0..1500 {
            write
                .insert(ActivationRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id: Uuid::now_v7(),
                    role_id: reader,
                    org_id: units[1].as_uuid(),
                    reason: "test".to_owned(),
                    minutes: 60,
                    status: ACTIVE.to_owned(),
                    approval_id: None,
                    decided_by: None,
                    starts_at: Some(now - hour),
                    expires_at: Some(now + hour),
                    ended_at: None,
                    created_at: now,
                })
                .exec()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        let mut active = Vec::new();
        for _ in 0..3 {
            let user = person(&tenant).await;
            member(&tenant, user, reader, Some(units[1]), true, None).await;
            activation(&tenant, (user, reader, units[1]), ACTIVE, now - hour, now + hour).await;
            active.push(user);
        }
        let dormant = person(&tenant).await;
        member(&tenant, dormant, reader, Some(units[1]), true, None).await;
        assert_eq!(
            ids(&services, &tenant, HolderQuery::new(NOTES_READ, units[0])).await,
            set(&active)
        );
    })
    .await
    .unwrap();
}

/// Hơn 1000 membership đang kích hoạt: danh sách id đi vào câu trang vẫn chạy trên cả hai database.
#[tokio::test]
async fn hon_nghin_membership_dang_kich_hoat() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0]).await;
        let reader = make_role(&tenant, role(&[("notes.read", "tenant")])).await;
        let (now, hour) = (Timestamp::now(), Duration::from_hours(1));
        let key = TenantKey::new(tenant.id());
        let write = tenant.db().begin_write().await.unwrap();
        let mut active = BTreeSet::new();
        for index in 0..1100 {
            let user = Uuid::now_v7();
            write
                .insert(UserRow {
                    id: user,
                    tenant_id: key,
                    email: format!("bulk{index}@example.com"),
                    name: "U".to_owned(),
                    password_hash: None,
                    disabled_at: None,
                    email_verified_at: None,
                    created_at: now,
                    updated_at: now,
                    last_sign_in_at: None,
                    search_text: String::new(),
                    name_folded: "u".to_owned(),
                    locale: None,
                    time_zone: None,
                    realm: "staff".to_owned(),
                    kind: "person".to_owned(),
                })
                .exec()
                .await
                .unwrap();
            write
                .insert(UserRoleRow {
                    id: Uuid::now_v7(),
                    tenant_id: key,
                    user_id: user,
                    role_id: reader,
                    org_id: Some(units[1].as_uuid()),
                    created_at: now,
                    conditions: None,
                    eligible: true,
                })
                .exec()
                .await
                .unwrap();
            write
                .insert(ActivationRow {
                    id: Uuid::now_v7(),
                    tenant_id: key,
                    user_id: user,
                    role_id: reader,
                    org_id: units[1].as_uuid(),
                    reason: "test".to_owned(),
                    minutes: 60,
                    status: ACTIVE.to_owned(),
                    approval_id: None,
                    decided_by: None,
                    starts_at: Some(now - hour),
                    expires_at: Some(now + hour),
                    ended_at: None,
                    created_at: now,
                })
                .exec()
                .await
                .unwrap();
            active.insert(user);
        }
        write.commit().await.unwrap();
        let listed: BTreeSet<Uuid> =
            all_holders(&services, &tenant, HolderQuery::new(NOTES_READ, units[0]), None, 500)
                .await
                .into_iter()
                .map(|h| h.user_id)
                .collect();
        assert_eq!(listed, active);
        let at_unit = all_holders(
            &services,
            &tenant,
            HolderQuery::new(NOTES_READ, units[1]).not_inherited(),
            None,
            500,
        )
        .await;
        assert_eq!(at_unit.len(), 1100);
    })
    .await
    .unwrap();
}
