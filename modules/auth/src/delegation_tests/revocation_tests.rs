//! Thu hồi uỷ quyền: thu hồi đồng thời chỉ ghi một lần; khách con thu hồi uỷ quyền đến nó; khách giữa không thu hồi
//! uỷ quyền cấp cho khách cháu. Cả SQLite và Postgres.

use super::*;

/// Hai lần thu hồi cùng một uỷ quyền cùng lúc: cả hai trả 200, đúng một lần ghi (một event `delegation_revoked`,
/// người thu hồi không bị lần sau ghi đè). Cả SQLite và Postgres.
#[tokio::test]
async fn thu_hoi_dong_thoi_ghi_mot_lan() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let path = format!("/delegations/{}", granted["data"]["id"].as_str().unwrap());
        let (first, second) = tokio::join!(
            call(&chain, "DELETE", &path, &chain.admin, None, None),
            call(&chain, "DELETE", &path, &chain.admin, None, None),
        );
        assert_eq!((first.0, second.0), (StatusCode::OK, StatusCode::OK), "{first:?} {second:?}");
        assert_eq!(first.1["data"]["revoked_at"], second.1["data"]["revoked_at"]);
        let revoked: Vec<(uuid::Uuid,)> = chain.parent.db().read_latest()
            .sql("SELECT id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.delegation_revoked'")
            .all().await.unwrap();
        assert_eq!(revoked.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_con_thu_hoi_uy_quyen_den() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let delegation = granted["data"]["id"].as_str().unwrap().to_owned();
        let (status, listed) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");

        let owner = person(&services, &chain.child, "owner@child.example").await;
        let write = chain.child.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &chain.child, owner).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&chain.child).await;
        let owner = sign_in(&chain.app, "child", "owner@child.example").await;
        // Khách không nhận uỷ quyền này: như không có.
        let stranger_id = person(&services, &chain.app.tenant("stranger").await.unwrap(), "x@stranger.example").await;
        let stranger_tenant = chain.app.tenant("stranger").await.unwrap();
        let write = stranger_tenant.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &stranger_tenant, stranger_id).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&stranger_tenant).await;
        let stranger = sign_in(&chain.app, "stranger", "x@stranger.example").await;
        let path = format!("/delegations/{delegation}");
        let (status, refused) = call(&chain, "DELETE", &path, &stranger, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");

        let (status, revoked) = call(&chain, "DELETE", &path, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        assert!(revoked["data"]["revoked_at"].is_string(), "{revoked}");
        let (status, refused) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let (status, again) = call(&chain, "DELETE", &path, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK, "gọi lại an toàn: {again}");
        // Audit hai phía: khách cha giữ dòng, khách con thu hồi; mỗi bên đúng một event.
        for tenant in [&chain.parent, &chain.child] {
            let rows: Vec<(uuid::Uuid,)> = tenant.db().read()
                .sql("SELECT id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.delegation_revoked'")
                .all().await.unwrap();
            assert_eq!(rows.len(), 1, "{}", tenant.slug());
        }
    })
    .await
    .unwrap();
}

/// Khách giữa chuỗi cha → con → cháu không thu hồi được uỷ quyền cha cấp thẳng cho cháu; cháu thì được.
#[tokio::test]
async fn khach_giua_khong_thu_hoi_uy_quyen_cap_cho_chau() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let grandchild = chain.app.tenant("stranger").await.unwrap();
        let control = autoxide_testkit::all_tenants(chain.app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :parent, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :parent_path) || :own WHERE id = :child")
            .bind("parent", chain.child.id().as_uuid())
            .bind("parent_path", chain.child.id().as_uuid())
            .bind("own", grandchild.id().as_uuid().simple().to_string())
            .bind("child", grandchild.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        let body = json!({"child_tenant_id": grandchild.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let path = format!("/delegations/{}", granted["data"]["id"].as_str().unwrap());

        let mut tokens = Vec::new();
        for (tenant, email) in [(&chain.child, "owner@child.example"), (&grandchild, "owner@stranger.example")] {
            let owner = person(&services, tenant, email).await;
            let write = tenant.db().begin_write().await.unwrap();
            crate::role::grant_admin(&write, tenant, owner).await.unwrap();
            write.commit().await.unwrap();
            crate::testing::admin_without_mfa(tenant).await;
            tokens.push(sign_in(&chain.app, tenant.slug(), email).await);
        }
        let (status, refused) = call(&chain, "DELETE", &path, &tokens[0], None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
        let (status, revoked) = call(&chain, "DELETE", &path, &tokens[1], None, None).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
    })
    .await
    .unwrap();
}
