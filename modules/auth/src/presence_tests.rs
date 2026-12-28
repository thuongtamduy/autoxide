//! Hợp đồng `AccountPresence`: ai đã xoá tài khoản (lần xoá nào tính cho khách nào: `deleted_accounts_tests.rs`), và ai đang thuộc về một khách — tài khoản ở chính nó, uỷ quyền của khách cha,
//! lần cấp hỗ trợ của nền tảng, nhân sự khách gốc vào sandbox. Đọc bản vừa commit. Cả SQLite và Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api_key::entity::KeyRow;
use crate::oauth::entity::GrantRow;

fn presence(app: &TestApp) -> std::sync::Arc<dyn AccountPresence> {
    app.api::<dyn AccountPresence>().unwrap()
}

#[tokio::test]
async fn nguoi_cua_khach_cha_vao_bang_uy_quyen() {
    TestDatabase::run(async |test| {
        use crate::delegation_tests::{call, chain, person};
        let (chain, services) = chain(test).await;
        let presence = presence(&chain.app);
        let (parent, child) = (&chain.parent, &chain.child);
        let agent = person(&services, parent, "second@parent.example").await;
        let role: Uuid = chain.role_id.parse().unwrap();
        let system = autoxide_kernel::event::Actor::system();
        services.roles.set_user_roles(parent, system, agent, vec![role]).await.unwrap();
        let local = person(&services, child, "local@child.example").await;
        let stranger = chain.app.tenant("stranger").await.unwrap();
        let far = person(&services, &stranger, "far@stranger.example").await;
        let nobody = Uuid::now_v7();

        // Còn tài khoản ở bất kỳ khách nào là còn; ID không ai biết gì thì không phải đã xoá.
        let all = [agent, local, far, nobody];
        for tenant in [parent, child, &stranger] {
            assert!(presence.gone(tenant, &all).await.unwrap().is_empty());
        }
        assert!(presence.gone(child, &[]).await.unwrap().is_empty());

        // Thuộc về khách con: có tài khoản ở đó, hay có uỷ quyền còn hiệu lực. Quyết định đọc bản vừa commit.
        test.freeze_reads(chain.app.database()).await.unwrap();
        assert!(presence.belongs(child, local).await.unwrap());
        assert!(!presence.belongs(child, agent).await.unwrap(), "chưa uỷ quyền");
        let body =
            json!({"child_tenant_id": child.id().as_uuid(), "role_id": role, "reason": "Care"});
        let (status, granted) =
            call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        assert!(presence.belongs(child, agent).await.unwrap());
        for id in [far, nobody] {
            assert!(!presence.belongs(child, id).await.unwrap());
        }
        assert!(!presence.belongs(parent, local).await.unwrap(), "con không vào cha");
        let path = format!("/delegations/{}", granted["data"]["id"].as_str().unwrap());
        let (status, _) = call(&chain, "DELETE", &path, &chain.admin, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!presence.belongs(child, agent).await.unwrap(), "uỷ quyền vừa thu");
        assert!(presence.gone(child, &[agent]).await.unwrap().is_empty());

        services
            .users
            .delete(parent, autoxide_kernel::event::Actor::system(), agent)
            .await
            .unwrap();
        assert_eq!(presence.gone(child, &[agent]).await.unwrap(), [agent]);

        // Báo cho mọi module của khách con xoá: chỉ người không còn ở đâu, đúng event của lần xoá tài khoản, ghi ở khách con.
        assert_eq!(presence.forget_gone(child, &[agent, local, far]).await.unwrap(), [agent]);
        assert!(presence.forget_gone(child, &[local]).await.unwrap().is_empty());
        let told = async |tenant: &autoxide_kernel::tenancy::TenantContext| {
            let sql = "SELECT subject, payload FROM auth_events \
                       WHERE tenant_id = :tenant AND name = 'auth.user_deleted'";
            let rows: Vec<(String, String)> =
                tenant.db().read_latest().sql(sql).all().await.unwrap();
            rows
        };
        let sent = told(child).await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].0, format!("auth.user:{agent}"));
        let payload: serde_json::Value = serde_json::from_str(&sent[0].1).unwrap();
        assert_eq!(payload["before"]["id"], agent.to_string());
        assert_eq!(told(parent).await.len(), 1, "lần xoá gốc ở khách cha");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_su_nen_tang_vao_bang_cap_ho_tro() {
    TestDatabase::run(async |test| {
        use crate::support_tests::{call, set_mode, setup};
        let (setup, _) = setup(test).await;
        let presence = presence(&setup.app);
        let (shop, agent) = (&setup.shop, setup.agent_id);
        assert!(presence.gone(shop, &[agent]).await.unwrap().is_empty());
        assert!(!presence.belongs(shop, agent).await.unwrap());
        let body = json!({
            "tenant_id": shop.id().as_uuid(), "staff_user_id": agent, "role_id": setup.role_id,
            "reason": "Support ticket 12", "basis": "support", "hours": 1, "scope": "read",
        });
        let (status, body) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert!(presence.belongs(shop, agent).await.unwrap());
        // Khách tắt vào hỗ trợ: lần cấp không còn mở gì.
        set_mode(&setup, "disabled").await;
        assert!(!presence.belongs(shop, agent).await.unwrap());
    })
    .await
    .unwrap();
}

/// Cửa vào của người gọi còn mở không, đọc trong transaction ghi: phiên, API key, grant OAuth; người của khách khác thì không xét.
#[tokio::test]
async fn cua_vao_da_bi_cat() {
    TestDatabase::run(async |test| {
        use crate::delegation_tests::{chain, person};
        use autoxide_kernel::access::Principal;
        let (chain, services) = chain(test).await;
        let presence = presence(&chain.app);
        let tenant = &chain.parent;
        let ada = person(&services, tenant, "ada@parent.example").await;
        let base = || Principal::new(ada, []).in_tenant(tenant.id());
        let ask = async |principal: &Principal| {
            let transaction = tenant.db().begin_write().await.unwrap();
            let answer = presence.still_signed_in(&transaction, tenant, principal).await;
            transaction.rollback().await.unwrap();
            answer.map_err(|error| error.code().to_owned())
        };
        let ended = Err("auth.session_ended".to_owned());
        let (session, key, grant) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let by_session = base().with_session(session);
        let by_key = base().via_api_key(key);
        let by_grant = base()
            .with_oauth(autoxide_kernel::unstable::access::OAuthAccess::new(grant, "client", ""));
        for principal in [&by_session, &by_key, &by_grant] {
            assert_eq!(ask(principal).await, ended, "không có cửa vào nào như vậy");
        }
        // Dòng thật của key và grant: còn thì mở, thu hồi (xoá dòng key, ghi `revoked_at` cho grant) thì đóng.
        let (now, owner) = (Timestamp::now(), TenantKey::new(tenant.id()));
        let write = tenant.db().begin_write().await.unwrap();
        let row = KeyRow {
            id: key,
            tenant_id: owner,
            user_id: ada,
            name: "k".to_owned(),
            prefix: "p".to_owned(),
            key_hash: "h".to_owned(),
            expires_at: None,
            allowed_ips: None,
            rotated_from: None,
            org_id: None,
            last_used_at: None,
            created_at: now,
            kind: "human".to_owned(),
            status: "active".to_owned(),
            approved_by: None,
            approved_at: None,
            records_only: false,
            expiry_noticed_at: None,
        };
        write.insert(row).exec().await.unwrap();
        let row = GrantRow {
            tenant_id: owner,
            id: grant,
            user_id: ada,
            client_id: "client".to_owned(),
            client_name: "Client".to_owned(),
            registration: "manual".to_owned(),
            redirect_uri: "https://client.example/".to_owned(),
            resource: "https://api.example/mcp".to_owned(),
            code_challenge: "c".to_owned(),
            scope: String::new(),
            created_at: now,
            expires_at: now,
            last_used_at: None,
            revoked_at: None,
            parent_grant_id: None,
            actor_name: None,
        };
        write.insert(row).exec().await.unwrap();
        write.commit().await.unwrap();
        for principal in [&by_key, &by_grant] {
            assert_eq!(ask(principal).await, Ok(()));
        }
        let write = tenant.db().begin_write().await.unwrap();
        write.delete::<KeyRow>().filter(KeyRow::ID.eq(key)).exec().await.unwrap();
        let revoke = write.update::<GrantRow>().set(GrantRow::REVOKED_AT, Some(now));
        revoke.filter(GrantRow::ID.eq(grant)).exec().await.unwrap();
        write.commit().await.unwrap();
        for principal in [&by_key, &by_grant] {
            assert_eq!(ask(principal).await, ended);
        }
        assert_eq!(ask(&base()).await, Ok(()), "quyền dựng trong tiến trình");
        let visitor = by_session.clone().operating(chain.child.id());
        assert_eq!(ask(&visitor).await, Ok(()), "phiên ở khách khác");
    })
    .await
    .unwrap();
}
