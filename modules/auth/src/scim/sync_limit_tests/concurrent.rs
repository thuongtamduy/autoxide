//! Hai lần ghi đồng thời quanh cùng một người: một lần đồng bộ đã xét và giữ chỗ hạn mức, chưa ghi role thì lần kia đổi
//! nhóm hay luật rồi chạy xong. Lần đầu phải xét lại bằng dữ liệu mới; role và chỗ trong hạn mức cùng đúng. Cả SQLite
//! và Postgres.

use autoxide_kernel::db::Queries as _;

use super::*;

/// Chạy `slow`, dừng nó ngay sau khi giữ chỗ hạn mức, chạy trọn `other`, rồi cho `slow` đi tiếp.
async fn interleave<A, B>(
    setup: &Setup,
    slow: impl Future<Output = A>,
    other: impl Future<Output = B>,
) -> (A, B) {
    let (reached, at_pause) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    *setup.plan.pause_reserve.lock().unwrap() = Some((reached, resumed));
    // `Box::pin`: hai request đặt cạnh nhau trên stack của thread test thì tràn (bản debug).
    tokio::join!(
        Box::pin(slow),
        Box::pin(async move {
            at_pause.await.unwrap();
            let output = other.await;
            resume.send(()).unwrap();
            output
        })
    )
}

async fn join_group(setup: &Setup, group: &str, person: &str) -> (StatusCode, Value) {
    let path = format!("/Groups/{group}");
    scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(add(person))).await
}

/// Tên các role `person` đang giữ.
async fn role_names(setup: &Setup, person: &str) -> Vec<String> {
    let id = uuid::Uuid::parse_str(person).unwrap();
    let roles = setup.services.roles.user_roles(&setup.tenant, id).await.unwrap();
    roles.into_iter().map(|role| role.name).collect()
}

#[tokio::test]
async fn vao_hai_nhom_cung_luc_thi_giu_ca_hai_role_va_mot_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let person = user(&setup, &setup.admin_token, "both@alpha.example").await;
        let first = group(&setup, "First", &[]).await;
        let second = group(&setup, "Second", &[]).await;
        assert_eq!(map(&setup, &first, "sync").await.0, StatusCode::CREATED);
        assert_eq!(map(&setup, &second, "admin").await.0, StatusCode::CREATED);
        let ((slow, body), (other, _)) = interleave(
            &setup,
            join_group(&setup, &first, &person),
            join_group(&setup, &second, &person),
        )
        .await;
        assert_eq!((slow, other), (StatusCode::OK, StatusCode::OK), "{body}");
        assert_eq!(role_names(&setup, &person).await, ["admin", "sync"]);
        assert!(setup.plan.used().contains(&reference(&person)), "người giữ role phải có chỗ");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luat_bi_bo_giua_chung_thi_khong_cap_va_tra_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let person = user(&setup, &setup.admin_token, "late@alpha.example").await;
        let ops = group(&setup, "Ops", &[]).await;
        let (_, mapped) = map(&setup, &ops, "sync").await;
        let rule = format!("/scim/group-mappings/{}", mapped["data"]["id"].as_str().unwrap());
        let ((status, body), (removed, _)) = interleave(
            &setup,
            join_group(&setup, &ops, &person),
            admin_call(&setup, "DELETE", &rule, None),
        )
        .await;
        assert_eq!((status, removed), (StatusCode::OK, StatusCode::NO_CONTENT), "{body}");
        assert!(role_names(&setup, &person).await.is_empty());
        assert!(!setup.plan.used().contains(&reference(&person)), "chỗ kẹt ở người không có role");
    })
    .await
    .unwrap();
}

/// Event và điều kiện dựng từ các dòng đọc dưới khoá: role SCIM cấp thừa kế điều kiện đang có ở nút, event ghi role
/// theo thứ tự tên, trước và sau.
#[tokio::test]
async fn role_scim_thua_ke_dieu_kien_va_event_ghi_truoc_sau() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let person = user(&setup, &setup.admin_token, "ip@alpha.example").await;
        let id = uuid::Uuid::parse_str(&person).unwrap();
        let input = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "staff".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let staff =
            setup.services.roles.create(&setup.tenant, Actor::system(), input).await.unwrap();
        let conditions: crate::role::conditions::Conditions =
            serde_json::from_value(json!({"allowed_ips": ["10.0.0.0/8"]})).unwrap();
        let boss =
            crate::role::active_admin_ids(&setup.tenant.db().read_latest()).await.unwrap()[0];
        let boss = setup.services.roles.principal(&setup.tenant, boss).await.unwrap();
        let root = setup.tenant.id().as_uuid();
        let write = crate::role::MembershipWrite {
            org_id: root,
            role_ids: vec![staff.id],
            conditions: Some(conditions),
            eligible: Vec::new(),
        };
        setup
            .services
            .roles
            .set_conditional_memberships(&setup.tenant, &boss, id, vec![write])
            .await
            .unwrap();
        let ops = group(&setup, "Ops", &[]).await;
        assert_eq!(map(&setup, &ops, "sync").await.0, StatusCode::CREATED);
        let (status, body) = join_group(&setup, &ops, &person).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let latest = setup.tenant.db().read_latest();
        let rows = latest
            .find::<crate::role::entity::UserRoleRow>()
            .filter(crate::role::entity::UserRoleRow::USER_ID.eq(id))
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].conditions.is_some() && rows[0].conditions == rows[1].conditions);
        let events = crate::testing::recorded_events(&setup.services.database).await;
        let last = events.iter().rfind(|event| event.0 == "auth.memberships_changed").unwrap();
        let last: Value = serde_json::from_str(&last.3).unwrap();
        let unit = |state: &str| last[state][root.to_string()].clone();
        let (before, after) = (unit("before"), unit("after"));
        assert_eq!(before["roles"], json!(["staff"]), "{last}");
        assert_eq!(after["roles"], json!(["staff", "sync"]), "{last}");
        assert_eq!(before["conditions"], after["conditions"], "{last}");
    })
    .await
    .unwrap();
}
